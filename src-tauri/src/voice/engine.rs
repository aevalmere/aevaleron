//! Turns a recording into text with the engine Settings chose: Whisper on
//! this PC (base, the default, free and offline), Parakeet on this PC, or
//! Gemini with the person's key.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::settings::VoiceSettings;
use super::{gemini, model, settings, stream, vad, whisper};

/// What an engine heard; `cleaned` when it already tidied the text. `model`
/// is the file that heard it (`gemini` for Gemini), for the timing log.
pub struct Heard {
    pub text: String,
    pub cleaned: bool,
    pub model: String,
}

/// The languages Settings offers that Parakeet 0.6B hears; `auto` is left
/// to it, and it tells its 25 languages apart by itself.
const V3_HEARS: [&str; 9] = ["en", "auto", "es", "fr", "de", "it", "pt", "nl", "pl"];

/// The model an engine on this PC uses; None for Gemini. Parakeet 110M
/// hears English only and Parakeet 0.6B some languages: asked for one it
/// does not hear, a Parakeet engine's place is taken by Whisper's base
/// model, which keeps the Language setting true.
pub fn spec(s: &VoiceSettings) -> Option<&'static model::Spec> {
    let language = s.language.as_str();
    match s.engine.as_str() {
        settings::PARAKEET if language == "en" => Some(model::parakeet()),
        settings::PARAKEET_V3 if V3_HEARS.contains(&language) => Some(model::parakeet_v3()),
        settings::PARAKEET | settings::PARAKEET_V3 => Some(model::spec_for("base", language)),
        _ => s.whisper_size().map(|w| model::spec_for(w, language)),
    }
}

/// Whether Whisper is standing in for the Parakeet engine chosen.
pub fn stand_in(s: &VoiceSettings) -> bool {
    let own = spec(s).is_some_and(|m| m.id.starts_with("parakeet"));
    s.engine.starts_with("parakeet") && !own
}

/// The models that can hear `language` in place of `own` while it is not on
/// disk, the quickest good one first. English is heard by the English
/// models and by the ones for every language.
fn spares(own: &model::Spec, language: &str) -> Vec<&'static model::Spec> {
    let english = language == "en";
    let mut list: Vec<&'static model::Spec> = Vec::new();
    if english {
        list.push(model::parakeet());
    }
    let sizes = ["base", "tiny", "small"];
    list.extend(sizes.iter().map(|size| model::spec_for(size, language)));
    if english {
        list.extend(sizes.iter().map(|size| model::spec_for(size, "auto")));
    }
    if V3_HEARS.contains(&language) {
        list.push(model::parakeet_v3());
    }
    list.retain(|m| m.id != own.id);
    list
}

/// A model on disk that can hear the words while the chosen one is not
/// there. A dictation never waits for a download when there is one: the
/// first words after the default engine changed took 34 s on the owner's PC,
/// all of it the new model arriving, with last week's model beside it.
fn spare(s: &VoiceSettings) -> Option<PathBuf> {
    let own = spec(s)?;
    let others = spares(own, &s.language);
    others.into_iter().find_map(model::usable)
}

/// The model file to run now, if one is on disk: the chosen engine's (a
/// file an earlier build fetched counts until its replacement arrives), or
/// another that hears the language until the chosen one has arrived.
pub fn usable(s: &VoiceSettings) -> Option<PathBuf> {
    let own = spec(s)?;
    model::usable(own).or_else(|| spare(s))
}

/// Whether the engine can run now without a download or a missing key.
pub fn ready(s: &VoiceSettings) -> bool {
    match spec(s) {
        Some(m) => model::usable(m).is_some(),
        None => gemini::available(),
    }
}

/// Fetches the model in the background when only a file an earlier build
/// fetched is on disk, then deletes the old one.
pub fn upgrade(s: &VoiceSettings) {
    let Some(m) = spec(s) else { return };
    if model::ready(m) {
        model::drop_legacy(m);
        return;
    }
    if model::usable(m).is_none() {
        // Nothing of this model is here. With dictation or listening for
        // the name on, or a model from before on disk (voice is in use), it
        // is fetched now and not at the first words. That is the chosen
        // engine's model only: a model that stands in is never deleted, and
        // nothing else is fetched. The smoke run fetches what its probes ask
        // for.
        let wanted = s.dictation || s.wake || spare(s).is_some();
        if wanted && !crate::selftest::smoke_enabled() {
            fetch(s);
        }
        return;
    }
    crate::shell::async_runtime::spawn(async move {
        if model::ensure(m, &|_, _| {}).await.is_err() {
            return;
        }
        // The old file cannot be deleted while its model is loaded: the new
        // one takes its place in memory first.
        let old = model::legacy_for(m).any(|l| whisper::loaded(&model::path(l)));
        if old {
            let new = model::path(m);
            let swap = crate::shell::async_runtime::spawn_blocking(move || {
                whisper::unload();
                whisper::preload(&new)
            });
            let _ = swap.await;
        }
        model::drop_legacy(m);
    });
}

static FETCHING: AtomicBool = AtomicBool::new(false);

/// Downloads the chosen engine's model behind what the person is doing, one
/// at a time, and loads it once it is in if it is still the one chosen and
/// dictation keeps a model loaded. A failed download is tried again by the
/// next call.
pub fn fetch(s: &VoiceSettings) {
    let Some(m) = spec(s) else { return };
    if model::ready(m) || FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::shell::async_runtime::spawn(async move {
        let got = model::ensure(m, &|_, _| {}).await;
        FETCHING.store(false, Ordering::SeqCst);
        if got.is_err() {
            return;
        }
        let now = settings::get();
        let chosen = spec(&now).is_some_and(|x| x.id == m.id);
        if chosen && (now.dictation || now.wake) && whisper::cpu_ok() {
            let new = model::path(m);
            let load = crate::shell::async_runtime::spawn_blocking(move || {
                load_tuned(&new);
            });
            let _ = load.await;
        }
        model::drop_legacy(m);
    });
}

static TUNE_ASKED: AtomicBool = AtomicBool::new(false);
/// After the model is loaded the app is still starting; the measuring waits
/// for that to pass, and tries again this often while someone dictates.
const TUNE_WAIT: Duration = Duration::from_secs(8);
const TUNE_TRIES: u32 = 6;

/// Measures, a little later and on a thread of its own, how many threads
/// run the model at `path` quickest on this PC ([`whisper::tune`]). Once in
/// a run of the app, and never in the smoke run, whose probes time the
/// engine themselves and call the measuring by hand.
///
/// The answer is kept in the settings under the model's file and the
/// processor's thread count ([`tuned_name`]), and a later launch uses it
/// as it is ([`recall`]). The measuring builds a session for each count
/// and runs seven seconds of sound through each: it was most of what the
/// app did in its first half minute, on every launch.
pub fn tune_soon(path: PathBuf) {
    if crate::selftest::smoke_enabled() || remembered(&path).is_some() {
        return;
    }
    if TUNE_ASKED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let busy = || super::busy() || super::wake::working();
        for _ in 0..TUNE_TRIES {
            std::thread::sleep(TUNE_WAIT);
            if busy() {
                continue;
            }
            if let Some(line) = whisper::tune(&path, &busy) {
                super::log_line(&serde_json::json!({ "threads": line }));
                remember(&path, whisper::tuned());
                return;
            }
        }
    });
}

/// The settings key the measured thread counts are kept under.
const TUNED_KEY: &str = "voiceThreads";

fn logical() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// What a measurement is filed under: the model's file and how many
/// threads the processor has. Another model, or the same profile on
/// another PC, is measured afresh.
fn tuned_name(path: &Path, logical: usize) -> String {
    let file = path.file_name().map(|f| f.to_string_lossy().into_owned());
    format!("{}@{logical}", file.unwrap_or_default())
}

/// The count kept under `name` in the stored object, when it is one a
/// session can be made with.
fn tuned_in(all: Option<&serde_json::Value>, name: &str) -> Option<i32> {
    let n = all?.get(name)?.as_i64()?;
    (1..=64).contains(&n).then_some(n as i32)
}

fn remembered(path: &Path) -> Option<i32> {
    let all = crate::store::try_get()?.raw(TUNED_KEY);
    tuned_in(all.as_ref(), &tuned_name(path, logical()))
}

fn remember(path: &Path, threads: i32) {
    let Some(store) = crate::store::try_get().filter(|_| threads > 0) else {
        return;
    };
    let mut all = match store.raw(TUNED_KEY) {
        Some(serde_json::Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    all.insert(tuned_name(path, logical()), serde_json::json!(threads));
    store.set_raw(TUNED_KEY, serde_json::Value::Object(all));
}

/// Hands the engine the thread count measured for this model in an earlier
/// run, before the model is loaded, so its session is made with that count
/// from the start. The smoke run measures by hand and starts from nothing.
fn recall(path: &Path) {
    if crate::selftest::smoke_enabled() {
        return;
    }
    if let Some(n) = remembered(path) {
        whisper::set_tuned(n);
    }
}

/// Loads the model at `path` with its remembered thread count, or asks
/// for the count to be measured when there is none. Whether it loaded.
fn load_tuned(path: &Path) -> bool {
    recall(path);
    let loaded = whisper::preload(path);
    if loaded {
        tune_soon(path.to_path_buf());
    }
    loaded
}

/// `samples` with the silence before and after the speech cut off; None
/// when nothing was said.
pub fn trim(samples: &[f32]) -> Option<&[f32]> {
    vad::speech(samples).map(|r| &samples[r])
}

/// What the model at `path` is handed of `samples`; None when nothing was
/// said. Whisper gets the speech with the silence cut off. Parakeet gets all
/// of it: cut that close, the 110M model wrote the fixture's "tomorrow" as
/// "to morrow" and left out every comma, and its time grows with the clip by
/// little.
pub fn piece<'a>(path: &Path, samples: &'a [f32]) -> Option<&'a [f32]> {
    let speech = trim(samples)?;
    let whole = [model::parakeet(), model::parakeet_v3()]
        .iter()
        .any(|m| path == model::path(m));
    Some(if whole { samples } else { speech })
}

pub async fn transcribe(
    s: &VoiceSettings,
    samples: Vec<f32>,
    early: stream::Done,
    on_progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<Heard, String> {
    let Some(m) = spec(s) else {
        let text = gemini::transcribe(&samples, &s.language, s.cleanup).await?;
        return Ok(Heard {
            text,
            cleaned: s.cleanup,
            model: "gemini".into(),
        });
    };
    if !whisper::cpu_ok() {
        return Err(whisper::OLD_CPU.into());
    }
    let mut path = match model::usable(m).or_else(|| spare(s)) {
        Some(p) => p,
        None => model::ensure(m, on_progress).await?,
    };
    if !model::ready(m) && model::usable(m).is_none() {
        // Heard with another model that is on disk; the chosen one arrives
        // behind it.
        fetch(s);
    }
    if path != model::path(m) {
        // An earlier build's file. Should this engine not read it, its
        // replacement is fetched now rather than in the background.
        let old = path.clone();
        let reads = crate::shell::async_runtime::spawn_blocking(move || whisper::preload(&old));
        if !reads.await.unwrap_or(false) {
            path = model::ensure(m, on_progress).await?;
        }
    }
    let language = s.language.clone();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let text = crate::shell::async_runtime::spawn_blocking(move || {
        let rest = samples.get(early.upto..).unwrap_or_default();
        let tail = match piece(&path, rest) {
            Some(speech) => whisper::transcribe_after(&path, speech, &language, &early.text)?,
            None => String::new(),
        };
        Ok::<String, String>(stream::join(&early.text, &tail))
    })
    .await
    .map_err(|_| "Transcription stopped unexpectedly.".to_string())??;
    Ok(Heard {
        text,
        cleaned: false,
        model: name.unwrap_or_default(),
    })
}

/// Loads the model if it is on disk and not in memory, on a thread of its
/// own. A missing model waits for the first release, which shows the
/// download.
pub fn warm(s: &VoiceSettings) {
    if !whisper::cpu_ok() {
        return;
    }
    if let Some(path) = usable(s).filter(|p| !whisper::loaded(p)) {
        std::thread::spawn(move || {
            load_tuned(&path);
        });
    }
}

/// How long after the app starts the model is loaded.
const WARM_WAIT: Duration = Duration::from_secs(4);

/// [`warm`] for the app's start: the same load, a few seconds later and on
/// a thread that gives way to everything else, so the tray icon, the
/// shortcuts and the first bar are not waiting behind 64 MB of model. A
/// dictation that starts sooner loads it at once (voice::start calls
/// `warm`). The priority is the processor's only, not Windows' background
/// mode, which also slows the disk: a dictation that begins mid-load waits
/// for this same load to finish.
pub fn warm_later(s: &VoiceSettings) {
    if crate::selftest::smoke_enabled() {
        // The probes time the engine from a known start.
        return warm(s);
    }
    if !whisper::cpu_ok() {
        return;
    }
    let Some(path) = usable(s).filter(|p| !whisper::loaded(p)) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("voice-warm".into())
        .spawn(move || {
            std::thread::sleep(WARM_WAIT);
            // Settings may have changed while this waited: only the model
            // still chosen, and only while something keeps one loaded.
            let now = settings::get();
            let wanted = (now.dictation || now.wake) && usable(&now).as_ref() == Some(&path);
            if !wanted || whisper::loaded(&path) {
                return;
            }
            low_priority();
            load_tuned(&path);
        });
}

/// Lowers the calling thread's priority, for work nobody is waiting for.
fn low_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST,
    };
    // SAFETY: the calling thread's own pseudo handle.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_count_is_kept_per_model_and_processor() {
        let path = Path::new("C:/models/ggml-base-q5_1.bin");
        assert_eq!(tuned_name(path, 12), "ggml-base-q5_1.bin@12");
        let all = serde_json::json!({ "ggml-base-q5_1.bin@12": 4, "x@8": 0, "y@8": "six" });
        assert_eq!(tuned_in(Some(&all), "ggml-base-q5_1.bin@12"), Some(4));
        // The same model on a PC with another processor is measured anew.
        assert_eq!(tuned_in(Some(&all), "ggml-base-q5_1.bin@16"), None);
        // Nothing a session cannot be made with is taken from the file.
        assert_eq!(tuned_in(Some(&all), "x@8"), None);
        assert_eq!(tuned_in(Some(&all), "y@8"), None);
        assert_eq!(tuned_in(None, "x@8"), None);
    }

    fn ids(own: &model::Spec, language: &str) -> Vec<&'static str> {
        spares(own, language).iter().map(|m| m.id).collect()
    }

    #[test]
    fn english_is_heard_by_what_is_on_disk_until_the_chosen_model_arrives() {
        // Parakeet chosen and not here yet: Whisper's base model is the
        // first one asked for.
        let for_parakeet = ids(model::parakeet(), "en");
        assert_eq!(for_parakeet[0], "base.en");
        assert!(!for_parakeet.contains(&"parakeet-110m"));
        assert!(for_parakeet.contains(&"base"), "{for_parakeet:?}");
        // The default engine, Whisper base, not here yet: Parakeet, which
        // the builds before this one fetched as their default, hears it.
        let for_base = ids(model::spec_for("base", "en"), "en");
        assert_eq!(for_base[0], "parakeet-110m");
        assert!(!for_base.contains(&"base.en"));
        // Parakeet stands in for the other Whisper models too.
        let for_small = ids(model::spec_for("small", "en"), "en");
        assert_eq!(for_small[0], "parakeet-110m");
        assert!(!for_small.contains(&"small.en"));
    }

    #[test]
    fn another_language_is_never_handed_to_an_english_model() {
        let chinese = ids(model::spec_for("base", "zh"), "zh");
        assert_eq!(chinese, ["tiny", "small"]);
        let french = ids(model::spec_for("base", "fr"), "fr");
        assert_eq!(french, ["tiny", "small", "parakeet-0.6b-v3"]);
    }
}
