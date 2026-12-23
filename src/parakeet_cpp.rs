//! Parakeet TDT through parakeet.cpp (ggml): one engine for Vulkan (AMD,
//! Intel, NVIDIA), CUDA and CPU. The default model, v3, covers 25 European
//! languages and finds the language by itself.
//!
//! `scripts/build-parakeet.sh` builds two copies of `libparakeet.so`: a GPU one
//! (Vulkan or CUDA) and a CPU one. Each holds its own hidden ggml, so either
//! can load next to whisper.cpp's. Which copy to use is measured once per
//! machine (see [`pick_kind`]): a weak built-in GPU can be slower than the CPU.

use crate::asr::{ModelStatus, Progress, Transcriber};
use crate::config::Config;
use anyhow::{anyhow, bail, Context, Result};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const HF_BASE: &str = "https://huggingface.co/mudler/parakeet-cpp-gguf/resolve/main";
const LIB_NAME: &str = "libparakeet.so";
/// Live models per library copy ([gpu, cpu]). Each copy has one shared GPU
/// backend, which may be shut down only after its last model is freed.
static LIVE: Mutex<[usize; 2]> = Mutex::new([0, 0]);

/// File, under the data folder, that holds the measured GPU-or-CPU choice.
const CHOICE_FILE: &str = "parakeet-device.txt";

type LoadFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type LoadErrorFn = unsafe extern "C" fn() -> *const c_char;
type PcmFn = unsafe extern "C" fn(*mut c_void, *const f32, c_int, c_int, c_int) -> *mut c_char;
type FreeStringFn = unsafe extern "C" fn(*mut c_char);
type LastErrorFn = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type FreeFn = unsafe extern "C" fn(*mut c_void);
type ShutdownFn = unsafe extern "C" fn();

/// The C functions of one loaded `libparakeet.so`. The library is never
/// unloaded: GPU drivers keep threads in it.
struct Lib {
    load: LoadFn,
    load_error: LoadErrorFn,
    transcribe_pcm: PcmFn,
    /// Same, but writes only Latin letters (`patches/parakeet-latin-only.patch`).
    /// None in a library built before the patch.
    transcribe_pcm_latin: Option<PcmFn>,
    free_string: FreeStringFn,
    last_error: LastErrorFn,
    free: FreeFn,
    /// `pk::shutdown_backend`: frees GPU buffers while the driver is still up.
    /// Upstream says to call it before exit; skipping it aborts CUDA at exit.
    shutdown: Option<ShutdownFn>,
}

impl Lib {
    fn open(path: &Path) -> Result<Self> {
        let cpath = CString::new(path.as_os_str().as_encoded_bytes())?;
        // SAFETY: dlopen/dlsym on a path we built; RTLD_LOCAL keeps its symbols
        // apart from the other copy and from whisper.cpp.
        unsafe {
            let handle = libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if handle.is_null() {
                let err = CStr::from_ptr(libc::dlerror()).to_string_lossy().into_owned();
                bail!("loading {}: {err}", path.display());
            }
            let sym = |name: &str| -> Result<*mut c_void> {
                let cname = CString::new(name).unwrap();
                let p = libc::dlsym(handle, cname.as_ptr());
                if p.is_null() {
                    bail!("{} has no {name}", path.display());
                }
                Ok(p)
            };
            Ok(Self {
                load: std::mem::transmute::<*mut c_void, LoadFn>(sym("parakeet_capi_load")?),
                load_error: std::mem::transmute::<*mut c_void, LoadErrorFn>(sym(
                    "parakeet_capi_load_error",
                )?),
                transcribe_pcm: std::mem::transmute::<*mut c_void, PcmFn>(sym(
                    "parakeet_capi_transcribe_pcm",
                )?),
                transcribe_pcm_latin: sym("parakeet_capi_transcribe_pcm_latin")
                    .ok()
                    .map(|p| std::mem::transmute::<*mut c_void, PcmFn>(p)),
                free_string: std::mem::transmute::<*mut c_void, FreeStringFn>(sym(
                    "parakeet_capi_free_string",
                )?),
                last_error: std::mem::transmute::<*mut c_void, LastErrorFn>(sym(
                    "parakeet_capi_last_error",
                )?),
                free: std::mem::transmute::<*mut c_void, FreeFn>(sym("parakeet_capi_free")?),
                shutdown: sym("_ZN2pk16shutdown_backendEv")
                    .ok()
                    .map(|p| std::mem::transmute::<*mut c_void, ShutdownFn>(p)),
            })
        }
    }
}

/// A model loaded into one `libparakeet.so`.
pub struct ParakeetCpp {
    lib: Lib,
    ctx: Mutex<*mut c_void>,
    kind: Kind,
    /// Write only Latin letters; see [`uses_latin_letters`].
    latin_only: bool,
}

// SAFETY: the context is only used under the mutex; parakeet.cpp allows calls
// from any thread, one at a time.
unsafe impl Send for ParakeetCpp {}

impl ParakeetCpp {
    /// Download the model if needed, choose GPU or CPU, and load it.
    pub async fn load(cfg: &Config, progress: Progress<'_>) -> Result<Self> {
        let model = ensure_model(&cfg.parakeet_model, progress).await?;
        let kind = pick_kind(cfg, &model)?;
        println!("Loading Parakeet ({}, {})...", cfg.parakeet_model, kind.name());
        progress(ModelStatus::Loading {
            model: "Parakeet".into(),
        });
        let mut p = match Self::open(kind, &model) {
            Err(e) if kind == Kind::Gpu => {
                tracing::warn!("Parakeet GPU failed, using CPU: {e:#}");
                Self::open(Kind::Cpu, &model)
            }
            other => other,
        }?;
        p.latin_only = uses_latin_letters(&cfg.language);
        if p.latin_only && p.lib.transcribe_pcm_latin.is_none() {
            tracing::warn!("this Parakeet library is old: short words may come out in Russian letters; run scripts/install.sh");
        }
        Ok(p)
    }

    fn open(kind: Kind, model: &Path) -> Result<Self> {
        let lib = Lib::open(&lib_path(kind).with_context(|| {
            format!("no {} parakeet library (run scripts/build-parakeet.sh)", kind.name())
        })?)?;
        let cmodel = CString::new(model.as_os_str().as_encoded_bytes())?;
        // SAFETY: valid C string; the result is checked for null.
        let ctx = unsafe { (lib.load)(cmodel.as_ptr()) };
        if ctx.is_null() {
            // SAFETY: load_error never returns null.
            let err = unsafe { CStr::from_ptr((lib.load_error)()) };
            bail!("loading {}: {}", model.display(), err.to_string_lossy());
        }
        LIVE.lock().unwrap()[kind as usize] += 1;
        let p = Self {
            lib,
            ctx: Mutex::new(ctx),
            kind,
            latin_only: false,
        };
        // The first call builds GPU pipelines; do it now, not on the first dictation.
        p.transcribe(&test_audio(1.0))
            .context("first Parakeet run")?;
        Ok(p)
    }
}

impl Transcriber for ParakeetCpp {
    fn transcribe(&self, audio_16k_mono: &[f32]) -> Result<String> {
        let ctx = self.ctx.lock().unwrap();
        let n = c_int::try_from(audio_16k_mono.len()).context("clip too long")?;
        let transcribe = match self.lib.transcribe_pcm_latin {
            Some(latin) if self.latin_only => latin,
            _ => self.lib.transcribe_pcm,
        };
        // SAFETY: ctx is a live context; the audio slice outlives the call.
        let text = unsafe { transcribe(*ctx, audio_16k_mono.as_ptr(), n, 16000, 0) };
        if text.is_null() {
            // SAFETY: last_error returns a valid C string for a live context.
            let err = unsafe { CStr::from_ptr((self.lib.last_error)(*ctx)) };
            bail!("Parakeet ({}): {}", self.kind.name(), err.to_string_lossy());
        }
        // SAFETY: text is a malloc'd C string we own until free_string.
        let out = unsafe { CStr::from_ptr(text) }.to_string_lossy().trim().to_string();
        unsafe { (self.lib.free_string)(text) };
        Ok(out)
    }
}

impl Drop for ParakeetCpp {
    fn drop(&mut self) {
        let ctx = *self.ctx.get_mut().unwrap();
        let mut live = LIVE.lock().unwrap();
        live[self.kind as usize] -= 1;
        // SAFETY: ctx came from load and is freed once. The shared backend goes
        // only with the last model of this copy (a reload loads the new model
        // before it drops the old one).
        unsafe {
            (self.lib.free)(ctx);
            if live[self.kind as usize] == 0 {
                if let Some(shutdown) = self.lib.shutdown {
                    shutdown();
                }
            }
        }
    }
}

/// Whether the `language` setting is written in the Latin alphabet. Parakeet v3
/// guesses the language of each clip, and on one short word it can guess Russian
/// ("test" came out as "Эмокс."). "auto" allows every alphabet.
fn uses_latin_letters(language: &str) -> bool {
    let language = language.trim().to_ascii_lowercase();
    let code = language.split(['-', '_']).next().unwrap_or("");
    !matches!(code, "" | "auto" | "bg" | "ru" | "uk" | "el" | "be" | "mk" | "sr")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gpu = 0,
    Cpu = 1,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Gpu => "gpu",
            Kind::Cpu => "cpu",
        }
    }
}

/// Where the `kind` copy of `libparakeet.so` is: `$FLUIDSIREN_PARAKEET_DIR`,
/// then next to the installed binary, then in the cargo `target` folder.
fn lib_path(kind: Kind) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("FLUIDSIREN_PARAKEET_DIR") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(bin) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        roots.push(bin.join("../lib/fluidsiren/parakeet")); // ~/.local/bin -> ~/.local/lib
        roots.push(bin.join("../parakeet")); // target/release -> target/parakeet
    }
    roots
        .into_iter()
        .map(|r| r.join(kind.name()).join(LIB_NAME))
        .find(|p| p.is_file())
}

/// Which GPU engine the installed GPU copy uses ("cuda" or "vulkan"), from the
/// `backend` file `scripts/build-parakeet.sh` writes next to it.
pub fn gpu_backend() -> Option<String> {
    let lib = lib_path(Kind::Gpu)?;
    let text = std::fs::read_to_string(lib.with_file_name("backend")).ok()?;
    Some(text.trim().to_string())
}

/// Best model for this machine, measured on 2026-12-20 (README "Speech models"):
/// f16 on CUDA (more accurate and faster there); q8_0 on Vulkan (faster on the
/// Radeon 890M: 109 ms vs 129 ms) and on the CPU (smaller download).
pub fn auto_model(gpu_backend: Option<&str>) -> &'static str {
    match gpu_backend {
        Some("cuda") => "tdt-0.6b-v3-f16",
        _ => crate::config::DEFAULT_PARAKEET_MODEL,
    }
}

/// One line for Settings: what "auto" uses on this machine. Reads files only;
/// never loads a model.
pub fn describe_auto() -> String {
    let backend = gpu_backend();
    let model = auto_model(backend.as_deref());
    let size = if model.ends_with("f16") { "f16" } else { "q8_0" };
    let gpu = match backend.as_deref() {
        Some("cuda") => "NVIDIA GPU (CUDA)",
        Some("vulkan") => "GPU (Vulkan)",
        Some(other) => return format!("Auto: Parakeet v3 {size}, GPU engine {other}"),
        None => return format!("Auto: Parakeet v3 {size} on the CPU (no GPU engine installed)"),
    };
    let choice = lib_path(Kind::Gpu).and_then(|lib| {
        let file = Config::models_dir().ok()?.join("..").join(CHOICE_FILE);
        read_choice(&file, &choice_key(model, &lib))
    });
    match choice {
        Some(Kind::Gpu) => format!("Auto: Parakeet v3 {size} on the {gpu}"),
        Some(Kind::Cpu) => format!("Auto: Parakeet v3 {size} on the CPU (faster than this {gpu})"),
        None => format!("Auto: Parakeet v3 {size}; {gpu} or CPU, whichever is faster (timed once)"),
    }
}

/// Body of `fluidsiren --prepare`, run by the installer: download the model
/// "auto" picks and time GPU against CPU, so the first dictation does not.
pub fn prepare_main() -> Result<()> {
    if Config::move_old_default_to_auto()? {
        println!("==> Speech model setting: Whisper base.en (the old default) is now \"auto\"");
    }
    let mut cfg = Config::default();
    cfg.parakeet_model = auto_model(gpu_backend().as_deref()).to_string();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let model = rt.block_on(ensure_model(&cfg.parakeet_model, &|_| {}))?;
    let kind = pick_kind(&cfg, &model)?;
    println!("==> Parakeet ready: {} on {}", cfg.parakeet_model, kind.name());
    Ok(())
}

/// GPU or CPU, from `parakeet_device` ("gpu", "cpu" or "auto"). For "auto",
/// use the stored result of an earlier timing, or time both now and store it.
fn pick_kind(cfg: &Config, model: &Path) -> Result<Kind> {
    match cfg.parakeet_device.as_str() {
        "gpu" => return Ok(Kind::Gpu),
        "cpu" => return Ok(Kind::Cpu),
        _ => {}
    }
    let Some(gpu) = lib_path(Kind::Gpu) else {
        return Ok(Kind::Cpu);
    };
    let key = choice_key(&cfg.parakeet_model, &gpu);
    let file = Config::models_dir()?.join("..").join(CHOICE_FILE);
    if let Some(kind) = read_choice(&file, &key) {
        return Ok(kind);
    }
    println!("Timing Parakeet on GPU and CPU (once per machine)...");
    let gpu_ms = time_in_child(Kind::Gpu, model);
    let cpu_ms = time_in_child(Kind::Cpu, model);
    let kind = faster(gpu_ms, cpu_ms);
    println!(
        "Parakeet: GPU {}, CPU {} -> using {}",
        fmt_ms(gpu_ms),
        fmt_ms(cpu_ms),
        kind.name()
    );
    // Store only a real measurement; if both failed, time again next start.
    if gpu_ms.is_some() || cpu_ms.is_some() {
        let _ = std::fs::write(&file, format!("{key}\t{}\n", kind.name()));
    }
    Ok(kind)
}

/// GPU only when it worked and beat the CPU.
fn faster(gpu_ms: Option<f64>, cpu_ms: Option<f64>) -> Kind {
    match (gpu_ms, cpu_ms) {
        (Some(g), Some(c)) if g < c => Kind::Gpu,
        (Some(_), None) => Kind::Gpu,
        _ => Kind::Cpu,
    }
}

fn fmt_ms(ms: Option<f64>) -> String {
    ms.map_or("failed".into(), |m| format!("{m:.0} ms"))
}

/// The stored choice is valid for one model and one GPU library build.
fn choice_key(model: &str, gpu_lib: &Path) -> String {
    let stamp = std::fs::metadata(gpu_lib)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    format!("{model}@{stamp}")
}

fn read_choice(file: &Path, key: &str) -> Option<Kind> {
    let text = std::fs::read_to_string(file).ok()?;
    let (k, v) = text.trim().split_once('\t')?;
    (k == key).then_some(())?;
    match v {
        "gpu" => Some(Kind::Gpu),
        "cpu" => Some(Kind::Cpu),
        _ => None,
    }
}

/// Run `fluidsiren --time-parakeet <kind> <model>` and read its median time.
/// A child process, so a GPU driver crash cannot take the app down.
fn time_in_child(kind: Kind, model: &Path) -> Option<f64> {
    let mut child = std::process::Command::new(crate::scope::self_exe())
        .arg("--time-parakeet")
        .arg(kind.name())
        .arg(model)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                tracing::warn!("Parakeet {} timing did not finish", kind.name());
                return None;
            }
        }
    }
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
    // Read the line even if the process crashed while exiting.
    out.lines()
        .find_map(|l| l.strip_prefix("median_ms "))
        .and_then(|v| v.trim().parse().ok())
}

/// Body of `fluidsiren --time-parakeet <gpu|cpu> <model>`: load, then print the
/// median time of three runs on an 8 s clip.
pub fn time_main(kind: &str, model: &Path) -> Result<()> {
    let kind = match kind {
        "gpu" => Kind::Gpu,
        "cpu" => Kind::Cpu,
        other => bail!("unknown kind {other}"),
    };
    let p = ParakeetCpp::open(kind, model)?;
    let clip = test_audio(8.0);
    let mut times: Vec<f64> = (0..3)
        .map(|_| {
            let t = std::time::Instant::now();
            p.transcribe(&clip).map(|_| t.elapsed().as_secs_f64() * 1000.0)
        })
        .collect::<Result<_>>()?;
    times.sort_by(f64::total_cmp);
    println!("median_ms {:.1}", times[1]);
    Ok(())
}

/// `secs` of quiet, varied noise. Parakeet's run time depends on the length,
/// not the words.
fn test_audio(secs: f32) -> Vec<f32> {
    let mut x = 0x2545_f491_u32;
    (0..(secs * 16000.0) as usize)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 0.02
        })
        .collect()
}

/// Download `<name>.gguf` into the models folder on first use.
async fn ensure_model(name: &str, progress: Progress<'_>) -> Result<PathBuf> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
        bail!("bad Parakeet model name '{name}'");
    }
    let path = Config::models_dir()?.join(format!("parakeet-{name}.gguf"));
    if path.exists() {
        return Ok(path);
    }
    let Some(_lock) = crate::asr::lock_download(&path)? else {
        return Ok(path);
    };
    let url = format!("{HF_BASE}/{name}.gguf");
    eprintln!("Downloading Parakeet model '{name}' (one-time)...");
    let resp = reqwest::get(&url).await.with_context(|| format!("GET {url}"))?;
    if !resp.status().is_success() {
        return Err(anyhow!("Parakeet download failed ({}): {url}", resp.status()));
    }
    let tmp = path.with_extension("part");
    crate::asr::stream_to_file(resp, &tmp, &|percent| {
        progress(ModelStatus::Downloading {
            model: "Parakeet".into(),
            percent,
        })
    })
    .await
    .with_context(|| format!("downloading {url}"))?;
    tokio::fs::rename(&tmp, &path).await?;
    eprintln!("Saved model to {}", path.display());
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_only_when_it_works_and_wins() {
        assert_eq!(faster(Some(30.0), Some(200.0)), Kind::Gpu);
        assert_eq!(faster(Some(800.0), Some(280.0)), Kind::Cpu); // weak built-in GPU
        assert_eq!(faster(None, Some(280.0)), Kind::Cpu);
        assert_eq!(faster(Some(30.0), None), Kind::Gpu);
        assert_eq!(faster(None, None), Kind::Cpu);
    }

    #[test]
    fn latin_letters_follow_the_language_setting() {
        for l in ["en", "es", "EN", "en-GB", "pl", " de "] {
            assert!(uses_latin_letters(l), "{l}");
        }
        for l in ["auto", "", "ru", "uk_UA", "bg", "el"] {
            assert!(!uses_latin_letters(l), "{l}");
        }
    }

    /// Jacob said "test" and got "Эмокс." (2026-12-23). Runs every 16 kHz mono
    /// .wav in FLUIDSIREN_SHORT_WORDS_DIR (clips of one Latin-alphabet word) with half
    /// a second of silence on each side, as in a hotkey recording.
    #[test]
    #[ignore = "needs built parakeet libraries, a model and one-word clips"]
    fn short_words_stay_in_latin_letters() {
        let env = |k: &str| PathBuf::from(std::env::var_os(k).unwrap());
        let foreign = |t: &str| t.chars().any(|c| ('\u{370}'..'\u{1d00}').contains(&c));
        let clips: Vec<Vec<f32>> = std::fs::read_dir(env("FLUIDSIREN_SHORT_WORDS_DIR"))
            .unwrap()
            .map(|e| {
                let silence = vec![0.0; 8000];
                let word = crate::audio::load_wav(&e.unwrap().path()).unwrap();
                [silence.clone(), word, silence].concat()
            })
            .collect();
        assert!(!clips.is_empty());
        for kind in [Kind::Gpu, Kind::Cpu] {
            let mut p = ParakeetCpp::open(kind, &env("FLUIDSIREN_PARAKEET_TEST_MODEL")).unwrap();
            let mut count = |latin_only| {
                p.latin_only = latin_only;
                clips.iter().filter(|c| foreign(&p.transcribe(c).unwrap())).count()
            };
            let (before, after) = (count(false), count(true));
            println!("{}: {} clips, {before} foreign before, {after} after", kind.name(), clips.len());
            assert!(before > 0, "clips do not show the problem");
            assert_eq!(after, 0);
        }
    }

    #[test]
    fn stored_choice_needs_the_same_key() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(CHOICE_FILE);
        std::fs::write(&file, "tdt-0.6b-v3-q8_0@100\tcpu\n").unwrap();
        assert_eq!(read_choice(&file, "tdt-0.6b-v3-q8_0@100"), Some(Kind::Cpu));
        assert_eq!(read_choice(&file, "tdt-0.6b-v3-q8_0@101"), None);
        assert_eq!(read_choice(&tmp.path().join("missing"), "x"), None);
    }

    #[test]
    fn test_audio_is_quiet_and_sized() {
        let a = test_audio(1.0);
        assert_eq!(a.len(), 16000);
        assert!(a.iter().all(|s| s.abs() <= 0.01));
    }

    /// Transcribes real speech with each built library. Needs
    /// FLUIDSIREN_PARAKEET_TEST_MODEL (a .gguf) and FLUIDSIREN_PARAKEET_TEST_WAV
    /// (16 kHz mono speech), and the libraries from scripts/build-parakeet.sh
    /// (set FLUIDSIREN_PARAKEET_DIR=target/parakeet).
    #[test]
    #[ignore = "needs built parakeet libraries, a model and a speech clip"]
    fn transcribes_speech_on_gpu_and_cpu() {
        let model = PathBuf::from(std::env::var_os("FLUIDSIREN_PARAKEET_TEST_MODEL").unwrap());
        let clip = std::env::var_os("FLUIDSIREN_PARAKEET_TEST_WAV").unwrap();
        let audio = crate::audio::load_wav(Path::new(&clip)).unwrap();
        for kind in [Kind::Gpu, Kind::Cpu] {
            let p = ParakeetCpp::open(kind, &model).unwrap();
            let text = p.transcribe(&audio).unwrap();
            println!("{}: {text}", kind.name());
            assert!(text.split_whitespace().count() >= 3, "{kind:?}: {text:?}");
        }
    }

    /// A Settings change loads the new model before it drops the old one, in
    /// the same library copy. The new model must keep working after that, and
    /// after a later reload. Also needs FLUIDSIREN_PARAKEET_TEST_MODEL2.
    #[test]
    #[ignore = "needs built parakeet libraries, two models and a speech clip"]
    fn reload_keeps_the_new_model_working() {
        let env = |k: &str| PathBuf::from(std::env::var_os(k).unwrap());
        let (m1, m2) = (env("FLUIDSIREN_PARAKEET_TEST_MODEL"), env("FLUIDSIREN_PARAKEET_TEST_MODEL2"));
        let audio = crate::audio::load_wav(&env("FLUIDSIREN_PARAKEET_TEST_WAV")).unwrap();
        for kind in [Kind::Gpu, Kind::Cpu] {
            let mut current = ParakeetCpp::open(kind, &m1).unwrap();
            for model in [&m2, &m1, &m2] {
                let next = ParakeetCpp::open(kind, model).unwrap();
                current = next; // the old one drops here, after the new one loaded
                let text = current.transcribe(&audio).unwrap();
                println!("{} {}: {text}", kind.name(), model.display());
                assert!(text.split_whitespace().count() >= 3, "{kind:?}: {text:?}");
            }
            drop(current);
            // Everything freed; a fresh load must still work.
            let again = ParakeetCpp::open(kind, &m1).unwrap();
            assert!(again.transcribe(&audio).unwrap().split_whitespace().count() >= 3);
        }
    }

    /// Whisper (its own ggml, linked in) and Parakeet (hidden ggml) on the GPU
    /// in one process: Whisper, then Parakeet, then Whisper again. Also needs
    /// FLUIDSIREN_WHISPER_TEST_MODEL (a ggml .bin).
    #[test]
    #[ignore = "needs built parakeet libraries, Whisper and Parakeet models and a speech clip"]
    fn whisper_and_parakeet_share_a_process() {
        let env = |k: &str| PathBuf::from(std::env::var_os(k).unwrap());
        let audio = crate::audio::load_wav(&env("FLUIDSIREN_PARAKEET_TEST_WAV")).unwrap();
        let words = |t: String| t.split_whitespace().count();
        let whisper = crate::asr::Whisper::load(&env("FLUIDSIREN_WHISPER_TEST_MODEL"), "en").unwrap();
        assert!(words(whisper.transcribe(&audio).unwrap()) >= 3);
        let parakeet = ParakeetCpp::open(Kind::Gpu, &env("FLUIDSIREN_PARAKEET_TEST_MODEL")).unwrap();
        assert!(words(parakeet.transcribe(&audio).unwrap()) >= 3);
        assert!(words(whisper.transcribe(&audio).unwrap()) >= 3);
        drop(parakeet);
        assert!(words(whisper.transcribe(&audio).unwrap()) >= 3);
    }
}
