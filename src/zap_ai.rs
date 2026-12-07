//! Zap AI assistant backend: OpenCode CLI, Antigravity CLI, Ollama, and
//! custom OpenAI-compatible endpoints.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;

use serde::{Deserialize, Serialize};

use crate::backend::Waker;
use crate::settings::{ZapAiProvider, ZapAiSettings};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZapAiRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZapAiMessage {
    pub role: ZapAiRole,
    pub text: String,
    pub provider_used: Option<String>,
}

pub const GENERAL_THREAD_KEY: &str = "__general__";
const HISTORY_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZapAiThread {
    pub key: String,
    pub title: String,
    pub messages: Vec<ZapAiMessage>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ZapAiHistoryStore {
    version: u32,
    threads: Vec<ZapAiThread>,
}

pub fn load_history(path: &Path) -> Vec<ZapAiThread> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(store) = serde_json::from_str::<ZapAiHistoryStore>(&text) else {
        return Vec::new();
    };
    if store.version != HISTORY_VERSION {
        return Vec::new();
    }
    store.threads
}

pub fn save_history(path: &Path, threads: &[ZapAiThread]) {
    let store = ZapAiHistoryStore {
        version: HISTORY_VERSION,
        threads: threads.to_vec(),
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&store) {
        let _ = std::fs::write(path, json);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZapAiChatContext {
    pub chat_id: String,
    pub chat_title: String,
    pub transcript: String,
    pub message_count: usize,
    pub emoji_summary: String,
    pub image_paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedCli {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedModel {
    pub id: String,
    pub source: String,
}

const DISCOVERY_CACHE_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ZapAiDiscoveryCache {
    version: u32,
    clis: Vec<DetectedCli>,
    available_models: Vec<DetectedModel>,
}

/// Loads cached Zap AI CLI & model discovery results so the UI has instant
/// options on startup before the background refresh finishes.
pub fn load_cache(path: &Path) -> Option<CliStatus> {
    let text = std::fs::read_to_string(path).ok()?;
    let cache: ZapAiDiscoveryCache = serde_json::from_str(&text).ok()?;
    if cache.version != DISCOVERY_CACHE_VERSION {
        return None;
    }
    let opencode = cache
        .clis
        .iter()
        .find(|c| c.id == "opencode")
        .map(|c| c.path.clone());
    let antigravity = cache
        .clis
        .iter()
        .find(|c| c.id == "antigravity")
        .map(|c| c.path.clone());
    Some(CliStatus {
        opencode,
        antigravity,
        clis: cache.clis,
        available_models: cache.available_models,
        bootstrapping: false,
        last_note: None,
    })
}

/// Saves discovered CLIs and models (never API keys) to the local cache file.
pub fn save_cache(path: &Path, status: &CliStatus) {
    let cache = ZapAiDiscoveryCache {
        version: DISCOVERY_CACHE_VERSION,
        clis: status.clis.clone(),
        available_models: status.available_models.clone(),
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&cache) {
        let _ = std::fs::write(path, json);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliStatus {
    pub opencode: Option<PathBuf>,
    pub antigravity: Option<PathBuf>,
    pub clis: Vec<DetectedCli>,
    pub available_models: Vec<DetectedModel>,
    pub bootstrapping: bool,
    pub last_note: Option<String>,
}

pub enum ZapAiEvent {
    CliStatus(CliStatus),
    AttachedPhotos(Vec<PathBuf>),
    Reply {
        id: u64,
        result: Result<(String, String), String>,
    },
}

/// Opens a native file dialog on a background thread to pick photos for Zap AI.
pub fn spawn_pick_photos(waker: Waker, tx: mpsc::Sender<ZapAiEvent>) {
    std::thread::Builder::new()
        .name("zap-ai-pick-photos".to_owned())
        .spawn(move || {
            if let Some(paths) = rfd::FileDialog::new()
                .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
                .pick_files()
            {
                let _ = tx.send(ZapAiEvent::AttachedPhotos(paths));
                waker.wake();
            }
        })
        .ok();
}

struct CliSpec {
    id: &'static str,
    name: &'static str,
    names: &'static [&'static str],
}

const KNOWN_CLIS: &[CliSpec] = &[
    CliSpec {
        id: "opencode",
        name: "OpenCode CLI",
        names: &["opencode"],
    },
    CliSpec {
        id: "antigravity",
        name: "Antigravity CLI",
        names: &["agy", "antigravity"],
    },
    CliSpec {
        id: "claude",
        name: "Claude Code",
        names: &["claude"],
    },
    CliSpec {
        id: "codex",
        name: "Codex CLI",
        names: &["codex"],
    },
    CliSpec {
        id: "gemini",
        name: "Gemini CLI",
        names: &["gemini"],
    },
    CliSpec {
        id: "aider",
        name: "Aider",
        names: &["aider"],
    },
    CliSpec {
        id: "copilot",
        name: "GitHub Copilot CLI",
        names: &["copilot"],
    },
    CliSpec {
        id: "qwen",
        name: "Qwen Code",
        names: &["qwen"],
    },
    CliSpec {
        id: "goose",
        name: "Goose",
        names: &["goose"],
    },
    CliSpec {
        id: "amp",
        name: "Amp",
        names: &["amp"],
    },
    CliSpec {
        id: "cline",
        name: "Cline CLI",
        names: &["cline"],
    },
    CliSpec {
        id: "ollama",
        name: "Ollama CLI",
        names: &["ollama"],
    },
];

/// Locates all known AI CLI executables on PATH or in standard user install
/// locations.
pub fn discover_clis() -> CliStatus {
    let mut clis = Vec::new();
    let mut opencode = None;
    let mut antigravity = None;
    for spec in KNOWN_CLIS {
        let extra = match spec.id {
            "opencode" => extra_opencode_paths(),
            "antigravity" => extra_antigravity_paths(),
            _ => extra_common_paths(spec.names),
        };
        if let Some(path) = find_executable(spec.names, &extra) {
            if spec.id == "opencode" {
                opencode = Some(path.clone());
            } else if spec.id == "antigravity" {
                antigravity = Some(path.clone());
            }
            clis.push(DetectedCli {
                id: spec.id.to_owned(),
                name: spec.name.to_owned(),
                path,
            });
        }
    }
    CliStatus {
        opencode,
        antigravity,
        clis,
        available_models: Vec::new(),
        bootstrapping: false,
        last_note: None,
    }
}

fn find_executable(names: &[&str], extra: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(exe_name(name));
                if candidate.is_file() {
                    return Some(candidate);
                }
                #[cfg(windows)]
                {
                    let cmd = dir.join(format!("{name}.cmd"));
                    if cmd.is_file() {
                        return Some(cmd);
                    }
                }
            }
        }
    }
    extra.iter().find(|path| path.is_file()).cloned()
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) && !base.ends_with(".exe") {
        format!("{base}.exe")
    } else {
        base.to_owned()
    }
}

fn extra_opencode_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = home_dir() {
        paths.push(home.join(".bun").join("bin").join(exe_name("opencode")));
        paths.push(home.join(".local").join("bin").join(exe_name("opencode")));
        paths.push(
            home.join(".opencode")
                .join("bin")
                .join(exe_name("opencode")),
        );
        #[cfg(windows)]
        {
            paths.push(
                home.join("AppData")
                    .join("Roaming")
                    .join("npm")
                    .join("opencode.cmd"),
            );
        }
    }
    paths
}

fn extra_antigravity_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = home_dir() {
        #[cfg(windows)]
        {
            paths.push(
                home.join("AppData")
                    .join("Local")
                    .join("agy")
                    .join("bin")
                    .join("agy.exe"),
            );
            paths.push(
                home.join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("Antigravity")
                    .join("bin")
                    .join("antigravity.cmd"),
            );
        }
        #[cfg(not(windows))]
        {
            paths.push(home.join(".local").join("bin").join("agy"));
            paths.push(home.join(".local").join("bin").join("antigravity"));
            paths.push(PathBuf::from("/usr/local/bin/agy"));
            paths.push(PathBuf::from("/usr/local/bin/antigravity"));
        }
    }
    paths
}

fn extra_common_paths(names: &[&str]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = home_dir() {
        for name in names {
            paths.push(home.join(".local").join("bin").join(exe_name(name)));
            paths.push(home.join(".bun").join("bin").join(exe_name(name)));
            paths.push(home.join(".cargo").join("bin").join(exe_name(name)));
            #[cfg(windows)]
            {
                paths.push(
                    home.join("AppData")
                        .join("Roaming")
                        .join("npm")
                        .join(format!("{name}.cmd")),
                );
                paths.push(
                    home.join("AppData")
                        .join("Local")
                        .join("Programs")
                        .join(name)
                        .join(exe_name(name)),
                );
            }
        }
    }
    paths
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// Spawns a background scan for all installed AI CLIs and available models
/// without installing anything, updating the optional cache file on completion.
pub fn spawn_discover(
    settings: ZapAiSettings,
    cache_path: Option<PathBuf>,
    waker: Waker,
    tx: mpsc::Sender<ZapAiEvent>,
) {
    std::thread::Builder::new()
        .name("zap-ai-discover".to_owned())
        .spawn(move || {
            let mut status = discover_clis();
            status.available_models = discover_models(&settings, &status.clis);
            if let Some(path) = &cache_path {
                save_cache(path, &status);
            }
            let _ = tx.send(ZapAiEvent::CliStatus(status));
            waker.wake();
        })
        .ok();
}

/// Spawns a background bootstrap check that installs `opencode-ai` if missing
/// (via bun/npm or official installer), then reports all detected CLIs and
/// available models back, updating the optional cache file.
pub fn spawn_bootstrap(
    settings: ZapAiSettings,
    cache_path: Option<PathBuf>,
    waker: Waker,
    tx: mpsc::Sender<ZapAiEvent>,
) {
    std::thread::Builder::new()
        .name("zap-ai-bootstrap".to_owned())
        .spawn(move || {
            let mut status = discover_clis();
            let mut notes = Vec::new();
            if status.opencode.is_none() {
                if let Some(note) = try_install_opencode() {
                    notes.push(note);
                }
                if find_executable(&["opencode"], &extra_opencode_paths()).is_some() {
                    status = discover_clis();
                }
            }
            if status.antigravity.is_none() {
                notes.push(
                    "Antigravity CLI (agy) not found on PATH; install Antigravity or add agy to PATH."
                        .to_owned(),
                );
            }
            status.available_models = discover_models(&settings, &status.clis);
            if !notes.is_empty() {
                status.last_note = Some(notes.join(" "));
            }
            if let Some(path) = &cache_path {
                save_cache(path, &status);
            }
            let _ = tx.send(ZapAiEvent::CliStatus(status));
            waker.wake();
        })
        .ok();
}

/// Discovers available models in parallel from Ollama, configured
/// OpenAI-compatible / custom model endpoints, OpenCode CLI, and installed
/// agent CLIs.
pub fn discover_models(settings: &ZapAiSettings, clis: &[DetectedCli]) -> Vec<DetectedModel> {
    let mut models = Vec::new();
    let mut push_unique = |id: String, source: &str| {
        let trimmed = id.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        if !models
            .iter()
            .any(|m: &DetectedModel| m.id == trimmed && m.source == source)
        {
            models.push(DetectedModel {
                id: trimmed,
                source: source.to_owned(),
            });
        }
    };

    for custom in &settings.custom_models {
        if !custom.model_id.trim().is_empty() {
            push_unique(custom.model_id.clone(), "Custom");
        }
    }

    let (ollama_models, openai_models, opencode_models) = std::thread::scope(|s| {
        let ollama_handle = s.spawn(|| probe_ollama_models(settings, clis));
        let openai_handle = s.spawn(|| probe_openai_models(settings));
        let opencode_handle = s.spawn(|| probe_opencode_models(clis));
        (
            ollama_handle.join().unwrap_or_default(),
            openai_handle.join().unwrap_or_default(),
            opencode_handle.join().unwrap_or_default(),
        )
    });

    for (id, src) in ollama_models
        .into_iter()
        .chain(openai_models)
        .chain(opencode_models)
    {
        push_unique(id, &src);
    }

    // Add standard model defaults for detected agent CLIs so the model picker
    // always offers relevant options out-of-the-box.
    for cli in clis {
        let defaults: &[&str] = match cli.id.as_str() {
            "claude" => &["claude-sonnet-4-5", "claude-opus-4-5", "claude-haiku-4-5"],
            "codex" => &["gpt-5", "o3", "o4-mini"],
            "gemini" => &["gemini-2.5-pro", "gemini-2.5-flash"],
            "antigravity" => &[
                "gemini-2.5-pro",
                "gemini-2.5-flash",
                "claude-sonnet-4-5",
                "claude-opus-4-5",
            ],
            "qwen" => &["qwen3-coder-plus", "qwen2.5-coder-32b"],
            "copilot" => &["gpt-4.1", "claude-sonnet-4-5"],
            "aider" => &["sonnet", "gpt-4o", "deepseek"],
            "goose" | "amp" | "cline" => &["claude-sonnet-4-5", "gpt-4o"],
            _ => &[],
        };
        for id in defaults {
            push_unique((*id).to_owned(), &cli.name);
        }
    }

    models
}

/// Filters `all` models to those belonging to the currently active provider or
/// selected CLI agent. In `Auto` mode with no specific CLI selected, returns
/// all available models.
pub fn models_for_selection<'a>(
    settings: &ZapAiSettings,
    clis: &[DetectedCli],
    all: &'a [DetectedModel],
) -> Vec<&'a DetectedModel> {
    let source_filter: Option<&str> = match settings.provider {
        ZapAiProvider::OpenCode => Some("OpenCode CLI"),
        ZapAiProvider::AntigravityCli => Some("Antigravity CLI"),
        ZapAiProvider::Ollama => Some("Ollama"),
        ZapAiProvider::OpenAiCompatible => Some("OpenAI-compatible API"),
        ZapAiProvider::CustomModel => Some("Custom"),
        ZapAiProvider::Auto => {
            if settings.selected_cli.trim().is_empty() {
                None
            } else if settings.selected_cli == "ollama" {
                Some("Ollama")
            } else {
                clis.iter()
                    .find(|c| c.id == settings.selected_cli)
                    .map(|c| c.name.as_str())
                    .or(Some(settings.selected_cli.as_str()))
            }
        }
    };
    let Some(target) = source_filter else {
        return all.iter().collect();
    };
    let filtered: Vec<&DetectedModel> = all
        .iter()
        .filter(|m| {
            if target == "Ollama" {
                m.source == "Ollama" || m.source == "Ollama CLI"
            } else {
                m.source.eq_ignore_ascii_case(target)
            }
        })
        .collect();
    if filtered.is_empty() && settings.provider == ZapAiProvider::Auto {
        all.iter().collect()
    } else {
        filtered
    }
}

fn probe_ollama_models(settings: &ZapAiSettings, clis: &[DetectedCli]) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .ok();
    let ollama_base = settings.ollama_url.trim().trim_end_matches('/');
    if !ollama_base.is_empty()
        && let Some(client) = &client
        && let Ok(resp) = client.get(format!("{ollama_base}/api/tags")).send()
        && resp.status().is_success()
        && let Ok(text) = resp.text()
        && let Ok(tags) = serde_json::from_str::<OllamaTagsResponse>(&text)
    {
        for entry in tags.models {
            found.push((entry.name, "Ollama".to_owned()));
        }
    }
    if found.is_empty()
        && let Some(ollama_cli) = clis.iter().find(|c| c.id == "ollama")
        && let Ok(out) = Command::new(&ollama_cli.path).arg("list").output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines().skip(1) {
            if let Some(name) = line.split_whitespace().next() {
                found.push((name.to_owned(), "Ollama CLI".to_owned()));
            }
        }
    }
    found
}

fn probe_openai_models(settings: &ZapAiSettings) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
    else {
        return found;
    };
    let custom_base = settings.custom_endpoint.trim().trim_end_matches('/');
    if !custom_base.is_empty() {
        let models_url = normalize_openai_models_endpoint(custom_base);
        let mut req = client.get(&models_url);
        if !settings.custom_api_key.trim().is_empty() {
            req = req.bearer_auth(settings.custom_api_key.trim());
        }
        if let Ok(resp) = req.send()
            && resp.status().is_success()
            && let Ok(text) = resp.text()
            && let Ok(parsed) = serde_json::from_str::<OpenAiModelsResponse>(&text)
        {
            for entry in parsed.data {
                found.push((entry.id, "OpenAI-compatible API".to_owned()));
            }
        }
    }
    found
}

fn probe_opencode_models(clis: &[DetectedCli]) -> Vec<(String, String)> {
    let mut found = Vec::new();
    if let Some(opencode_cli) = clis.iter().find(|c| c.id == "opencode")
        && let Ok(out) = Command::new(&opencode_cli.path).arg("models").output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines().take(50) {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.contains(' ') {
                found.push((trimmed.to_owned(), "OpenCode CLI".to_owned()));
            }
        }
    }
    found
}

#[derive(Deserialize)]
struct OllamaTagsResponse {
    #[serde(default)]
    models: Vec<OllamaTagEntry>,
}

#[derive(Deserialize)]
struct OllamaTagEntry {
    name: String,
}

#[derive(Deserialize)]
struct OpenAiModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiModelEntry>,
}

#[derive(Deserialize)]
struct OpenAiModelEntry {
    id: String,
}

pub fn normalize_openai_models_endpoint(endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if let Some(base) = trimmed.strip_suffix("/chat/completions") {
        format!("{base}/models")
    } else if trimmed.ends_with("/models") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/models")
    }
}

fn try_install_opencode() -> Option<String> {
    if let Some(bun) = find_executable(&["bun"], &[]) {
        let out = Command::new(bun)
            .args(["install", "-g", "opencode-ai"])
            .output();
        if let Ok(out) = out
            && out.status.success()
        {
            return Some("Installed OpenCode CLI via bun.".to_owned());
        }
    }
    if let Some(npm) = find_executable(&["npm"], &[]) {
        let out = Command::new(npm)
            .args(["install", "-g", "opencode-ai"])
            .output();
        if let Ok(out) = out
            && out.status.success()
        {
            return Some("Installed OpenCode CLI via npm.".to_owned());
        }
    }
    #[cfg(not(windows))]
    if let Some(curl) = find_executable(&["curl"], &[]) {
        let out = Command::new("sh")
            .args(["-c", "curl -fsSL https://opencode.ai/install | bash"])
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output();
        let _ = curl;
        if let Ok(out) = out
            && out.status.success()
        {
            return Some("Installed OpenCode CLI via opencode.ai/install.".to_owned());
        }
    }
    Some("OpenCode CLI not installed automatically (install bun/npm or run https://opencode.ai/install).".to_owned())
}

pub struct ZapAiAsk {
    pub id: u64,
    pub settings: ZapAiSettings,
    pub history: Vec<ZapAiMessage>,
    pub chat_context: Option<ZapAiChatContext>,
    pub attached_images: Vec<PathBuf>,
    pub prompt: String,
}

/// Sends `ask.prompt` to the configured Zap AI backend on a background thread.
pub fn spawn_ask(ask: ZapAiAsk, waker: Waker, tx: mpsc::Sender<ZapAiEvent>) {
    std::thread::Builder::new()
        .name("zap-ai-ask".to_owned())
        .spawn(move || {
            let result = execute_prompt(
                &ask.settings,
                &ask.history,
                ask.chat_context.as_ref(),
                &ask.attached_images,
                &ask.prompt,
            );
            let _ = tx.send(ZapAiEvent::Reply {
                id: ask.id,
                result,
            });
            waker.wake();
        })
        .ok();
}

fn format_chat_context_block(ctx: &ZapAiChatContext) -> String {
    let mut out = format!(
        "Attached WhatsApp chat: \"{}\" ({} recent messages)\n",
        ctx.chat_title, ctx.message_count
    );
    if !ctx.emoji_summary.is_empty() {
        out.push_str(&format!("Emojis & reactions seen: {}\n", ctx.emoji_summary));
    }
    if !ctx.image_paths.is_empty() {
        out.push_str("Recent downloaded photos in this chat:\n");
        for path in &ctx.image_paths {
            out.push_str(&format!("- {}\n", path.display()));
        }
    }
    if !ctx.transcript.is_empty() {
        out.push_str("\nRecent chat transcript:\n");
        out.push_str(&ctx.transcript);
        out.push('\n');
    }
    out
}

fn execute_prompt(
    settings: &ZapAiSettings,
    history: &[ZapAiMessage],
    chat_context: Option<&ZapAiChatContext>,
    attached_images: &[PathBuf],
    prompt: &str,
) -> Result<(String, String), String> {
    let mut prompt_with_chat = match chat_context {
        Some(ctx) => format!(
            "{}\nUser request: {}",
            format_chat_context_block(ctx),
            prompt
        ),
        None => prompt.to_owned(),
    };
    if !attached_images.is_empty() {
        prompt_with_chat.push_str("\nUser-attached photos:\n");
        for p in attached_images {
            prompt_with_chat.push_str(&format!("- {}\n", p.display()));
        }
    }
    let contextual = format_prompt_with_history(history, &prompt_with_chat);
    let clis = discover_clis();
    match settings.provider {
        ZapAiProvider::Auto => {
            let mut errors = Vec::new();
            let mut ordered: Vec<&DetectedCli> = Vec::new();
            if !settings.selected_cli.trim().is_empty()
                && let Some(preferred) = clis.clis.iter().find(|c| c.id == settings.selected_cli)
            {
                ordered.push(preferred);
            }
            for cli in &clis.clis {
                if !ordered.iter().any(|existing| existing.id == cli.id) {
                    ordered.push(cli);
                }
            }
            if ordered.is_empty() {
                return Err(
                    "No AI CLI was found on PATH. Install an AI CLI (OpenCode, Antigravity, Claude, Codex, Gemini, Aider, Ollama) or configure Ollama / Custom Model in Settings > Zap AI."
                        .to_owned(),
                );
            }
            for cli in ordered {
                match run_detected_cli(cli, &settings.model, &contextual) {
                    Ok(reply) => return Ok((reply, cli.name.clone())),
                    Err(err) => errors.push(format!("{}: {err}", cli.name)),
                }
            }
            Err(format!(
                "No CLI backend succeeded ({}). Configure Ollama or a custom model in Settings > Zap AI.",
                errors.join("; ")
            ))
        }
        ZapAiProvider::OpenCode => {
            let path = clis
                .opencode
                .ok_or_else(|| "OpenCode CLI (opencode) was not found.".to_owned())?;
            run_opencode(&path, &settings.model, &contextual)
                .map(|reply| (reply, "OpenCode CLI".to_owned()))
        }
        ZapAiProvider::AntigravityCli => {
            let path = clis
                .antigravity
                .ok_or_else(|| "Antigravity CLI (agy) was not found.".to_owned())?;
            run_antigravity(&path, &contextual).map(|reply| (reply, "Antigravity CLI".to_owned()))
        }
        ZapAiProvider::Ollama => ask_ollama(
            settings,
            history,
            chat_context,
            attached_images,
            &prompt_with_chat,
        )
        .map(|reply| (reply, "Ollama".to_owned())),
        ZapAiProvider::OpenAiCompatible => ask_openai_compatible(
            settings,
            history,
            chat_context,
            attached_images,
            &prompt_with_chat,
        )
        .map(|reply| (reply, "OpenAI-compatible API".to_owned())),
        ZapAiProvider::CustomModel => {
            let selected = settings
                .selected_custom_model
                .and_then(|idx| settings.custom_models.get(idx))
                .or_else(|| settings.custom_models.first())
                .ok_or_else(|| {
                    "No custom model configured. Add one in Settings > Zap AI.".to_owned()
                })?;
            let label = if selected.name.trim().is_empty() {
                selected.model_id.trim().to_owned()
            } else {
                selected.name.trim().to_owned()
            };
            ask_openai_compatible_with(
                &selected.url,
                &selected.api_key,
                &selected.model_id,
                history,
                chat_context,
                attached_images,
                &prompt_with_chat,
            )
            .map(|reply| (reply, label))
        }
    }
}

fn format_prompt_with_history(history: &[ZapAiMessage], prompt: &str) -> String {
    if history.is_empty() {
        return prompt.to_owned();
    }
    let mut out = String::from("Conversation context:\n");
    for msg in history.iter().rev().take(6).rev() {
        let role = match msg.role {
            ZapAiRole::User => "User",
            ZapAiRole::Assistant => "Assistant",
        };
        out.push_str(role);
        out.push_str(": ");
        out.push_str(msg.text.trim());
        out.push('\n');
    }
    out.push_str("User: ");
    out.push_str(prompt.trim());
    out
}

fn run_detected_cli(cli: &DetectedCli, model: &str, prompt: &str) -> Result<String, String> {
    match cli.id.as_str() {
        "opencode" => run_opencode(&cli.path, model, prompt),
        "antigravity" => run_antigravity(&cli.path, prompt),
        "claude" => {
            let mut cmd = Command::new(&cli.path);
            cmd.arg("-p");
            if !model.trim().is_empty() {
                cmd.arg("--model").arg(model.trim());
            }
            cmd.arg(prompt);
            collect_cli_output(cmd, &cli.name)
        }
        "codex" => {
            let mut cmd = Command::new(&cli.path);
            cmd.arg("exec");
            if !model.trim().is_empty() {
                cmd.arg("--model").arg(model.trim());
            }
            cmd.arg(prompt);
            collect_cli_output(cmd, &cli.name)
        }
        "gemini" | "qwen" => {
            let mut cmd = Command::new(&cli.path);
            if !model.trim().is_empty() {
                cmd.arg("-m").arg(model.trim());
            }
            cmd.arg("-p").arg(prompt);
            collect_cli_output(cmd, &cli.name)
        }
        "aider" => {
            let mut cmd = Command::new(&cli.path);
            cmd.args(["--no-auto-commits", "--yes", "--message", prompt]);
            if !model.trim().is_empty() {
                cmd.arg("--model").arg(model.trim());
            }
            collect_cli_output(cmd, &cli.name)
        }
        "goose" => {
            let mut cmd = Command::new(&cli.path);
            cmd.args(["run", "-t", prompt]);
            collect_cli_output(cmd, &cli.name)
        }
        "amp" => {
            let mut cmd = Command::new(&cli.path);
            cmd.args(["-x", prompt]);
            collect_cli_output(cmd, &cli.name)
        }
        "ollama" => {
            let target_model = if model.trim().is_empty() {
                "llama3.2"
            } else {
                model.trim()
            };
            let mut cmd = Command::new(&cli.path);
            cmd.args(["run", target_model, prompt]);
            collect_cli_output(cmd, &cli.name)
        }
        _ => {
            let mut cmd = Command::new(&cli.path);
            cmd.arg(prompt);
            collect_cli_output(cmd, &cli.name)
        }
    }
}

fn collect_cli_output(mut cmd: Command, name: &str) -> Result<String, String> {
    let output = cmd
        .output()
        .map_err(|error| format!("failed to launch {name}: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(if stderr.trim().is_empty() {
            format!("exited with {}", output.status)
        } else {
            stderr.trim().to_owned()
        });
    }
    let reply = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if reply.is_empty() {
        return Err(format!("{name} returned an empty response."));
    }
    Ok(reply)
}

fn run_opencode(path: &Path, model: &str, prompt: &str) -> Result<String, String> {
    let mut cmd = Command::new(path);
    cmd.arg("run");
    if !model.trim().is_empty() {
        cmd.arg("--model").arg(model.trim());
    }
    cmd.arg(prompt);
    let output = cmd
        .output()
        .map_err(|error| format!("failed to launch opencode: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(stderr.trim().to_owned());
    }
    let reply = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if reply.is_empty() {
        return Err("OpenCode returned an empty response.".to_owned());
    }
    Ok(reply)
}

fn run_antigravity(path: &Path, prompt: &str) -> Result<String, String> {
    let output = Command::new(path)
        .args(["chat", "--prompt", prompt])
        .output()
        .map_err(|error| format!("failed to launch Antigravity CLI: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(if stderr.trim().is_empty() {
            format!("exited with {}", output.status)
        } else {
            stderr.trim().to_owned()
        });
    }
    let reply = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if reply.is_empty() {
        return Err("Antigravity CLI returned an empty response.".to_owned());
    }
    Ok(reply)
}

#[derive(Deserialize)]
struct OllamaResponse {
    message: Option<OllamaMsg>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct OllamaMsg {
    content: String,
}

fn encode_chat_images(
    chat_context: Option<&ZapAiChatContext>,
    attached_images: &[PathBuf],
) -> Vec<(String, String)> {
    use base64::Engine as _;
    let mut all_paths: Vec<&PathBuf> = attached_images.iter().collect();
    if let Some(ctx) = chat_context {
        for p in &ctx.image_paths {
            if !all_paths.contains(&p) {
                all_paths.push(p);
            }
        }
    }
    let mut encoded = Vec::new();
    for path in all_paths.into_iter().take(4) {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
            continue;
        }
        let mime = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            _ => "image/jpeg",
        };
        encoded.push((
            mime.to_owned(),
            base64::engine::general_purpose::STANDARD.encode(bytes),
        ));
    }
    encoded
}

fn ask_ollama(
    settings: &ZapAiSettings,
    history: &[ZapAiMessage],
    chat_context: Option<&ZapAiChatContext>,
    attached_images: &[PathBuf],
    prompt: &str,
) -> Result<String, String> {
    let base = settings.ollama_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("Ollama URL is empty.".to_owned());
    }
    let model = if settings.model.trim().is_empty() {
        "llama3.2"
    } else {
        settings.model.trim()
    };
    let url = format!("{base}/api/chat");
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let images: Vec<String> = encode_chat_images(chat_context, attached_images)
        .into_iter()
        .map(|(_, b64)| b64)
        .collect();
    let mut messages: Vec<serde_json::Value> = history
        .iter()
        .map(|m| {
            serde_json::json!({
                "role": match m.role {
                    ZapAiRole::User => "user",
                    ZapAiRole::Assistant => "assistant",
                },
                "content": m.text,
            })
        })
        .collect();
    if images.is_empty() {
        messages.push(serde_json::json!({
            "role": "user",
            "content": prompt,
        }));
    } else {
        messages.push(serde_json::json!({
            "role": "user",
            "content": prompt,
            "images": images,
        }));
    }
    let body = serde_json::json!({
        "model": model,
        "messages": messages,
        "stream": false,
    })
    .to_string();
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .map_err(|e| format!("Ollama request failed: {e}"))?;
    let text = resp
        .text()
        .map_err(|e| format!("Invalid Ollama response: {e}"))?;
    let body: OllamaResponse =
        serde_json::from_str(&text).map_err(|e| format!("Invalid Ollama response: {e}"))?;
    if let Some(err) = body.error {
        return Err(err);
    }
    body.message
        .map(|m| m.content.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Ollama returned an empty response.".to_owned())
}

#[derive(Deserialize)]
struct OpenAiResponse {
    choices: Option<Vec<OpenAiChoice>>,
    error: Option<OpenAiError>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: OpenAiMsg,
}

#[derive(Deserialize)]
struct OpenAiMsg {
    content: String,
}

#[derive(Deserialize)]
struct OpenAiError {
    message: String,
}

pub fn normalize_openai_endpoint(endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/chat/completions")
    }
}

fn ask_openai_compatible(
    settings: &ZapAiSettings,
    history: &[ZapAiMessage],
    chat_context: Option<&ZapAiChatContext>,
    attached_images: &[PathBuf],
    prompt: &str,
) -> Result<String, String> {
    ask_openai_compatible_with(
        &settings.custom_endpoint,
        &settings.custom_api_key,
        &settings.model,
        history,
        chat_context,
        attached_images,
        prompt,
    )
}

fn ask_openai_compatible_with(
    endpoint: &str,
    api_key: &str,
    model_name: &str,
    history: &[ZapAiMessage],
    chat_context: Option<&ZapAiChatContext>,
    attached_images: &[PathBuf],
    prompt: &str,
) -> Result<String, String> {
    if endpoint.trim().is_empty() {
        return Err("Custom OpenAI-compatible endpoint URL is empty.".to_owned());
    }
    let url = normalize_openai_endpoint(endpoint);
    let model = if model_name.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        model_name.trim()
    };
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let images = encode_chat_images(chat_context, attached_images);
    let mut messages: Vec<serde_json::Value> = history
        .iter()
        .map(|m| {
            serde_json::json!({
                "role": match m.role {
                    ZapAiRole::User => "user",
                    ZapAiRole::Assistant => "assistant",
                },
                "content": m.text,
            })
        })
        .collect();
    if images.is_empty() {
        messages.push(serde_json::json!({
            "role": "user",
            "content": prompt,
        }));
    } else {
        let mut parts = vec![serde_json::json!({
            "type": "text",
            "text": prompt,
        })];
        for (mime, b64) in images {
            parts.push(serde_json::json!({
                "type": "image_url",
                "image_url": {
                    "url": format!("data:{mime};base64,{b64}")
                }
            }));
        }
        messages.push(serde_json::json!({
            "role": "user",
            "content": parts,
        }));
    }
    let payload = serde_json::json!({
        "model": model,
        "messages": messages,
    })
    .to_string();
    let mut req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(payload);
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }
    let resp = req.send().map_err(|e| format!("API request failed: {e}"))?;
    let text = resp
        .text()
        .map_err(|e| format!("Invalid API response: {e}"))?;
    let body: OpenAiResponse =
        serde_json::from_str(&text).map_err(|e| format!("Invalid API response: {e}"))?;
    if let Some(err) = body.error {
        return Err(err.message);
    }
    body.choices
        .and_then(|c| c.into_iter().next())
        .map(|c| c.message.content.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "API returned an empty response.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_endpoint_normalization_appends_chat_completions_once() {
        assert_eq!(
            normalize_openai_endpoint("https://api.example.com/v1"),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(
            normalize_openai_endpoint("https://api.example.com/v1/chat/completions/"),
            "https://api.example.com/v1/chat/completions"
        );
    }

    #[test]
    fn openai_models_endpoint_normalization() {
        assert_eq!(
            normalize_openai_models_endpoint("https://api.example.com/v1"),
            "https://api.example.com/v1/models"
        );
        assert_eq!(
            normalize_openai_models_endpoint("https://api.example.com/v1/chat/completions/"),
            "https://api.example.com/v1/models"
        );
    }

    #[test]
    fn prompt_context_includes_recent_turns() {
        let history = vec![
            ZapAiMessage {
                role: ZapAiRole::User,
                text: "Hi".into(),
                provider_used: None,
            },
            ZapAiMessage {
                role: ZapAiRole::Assistant,
                text: "Hello!".into(),
                provider_used: Some("OpenCode CLI".into()),
            },
        ];
        let prompt = format_prompt_with_history(&history, "Help me reply");
        assert!(prompt.contains("User: Hi"));
        assert!(prompt.contains("Assistant: Hello!"));
        assert!(prompt.ends_with("User: Help me reply"));
    }

    #[test]
    fn cache_round_trip_preserves_clis_and_models() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zap_ai_cache.json");
        let status = CliStatus {
            opencode: Some(PathBuf::from("/usr/bin/opencode")),
            antigravity: None,
            clis: vec![DetectedCli {
                id: "opencode".into(),
                name: "OpenCode CLI".into(),
                path: PathBuf::from("/usr/bin/opencode"),
            }],
            available_models: vec![DetectedModel {
                id: "llama3.2".into(),
                source: "Ollama".into(),
            }],
            bootstrapping: false,
            last_note: None,
        };
        save_cache(&path, &status);
        let loaded = load_cache(&path).expect("cache should load");
        assert_eq!(loaded.opencode, status.opencode);
        assert_eq!(loaded.clis, status.clis);
        assert_eq!(loaded.available_models, status.available_models);
    }

    #[test]
    fn models_filter_matches_selected_cli() {
        let clis = vec![
            DetectedCli {
                id: "antigravity".into(),
                name: "Antigravity CLI".into(),
                path: PathBuf::from("agy"),
            },
            DetectedCli {
                id: "codex".into(),
                name: "Codex CLI".into(),
                path: PathBuf::from("codex"),
            },
        ];
        let all = vec![
            DetectedModel {
                id: "gemini-2.5-pro".into(),
                source: "Antigravity CLI".into(),
            },
            DetectedModel {
                id: "o3".into(),
                source: "Codex CLI".into(),
            },
        ];
        let mut settings = ZapAiSettings::default();
        assert_eq!(models_for_selection(&settings, &clis, &all).len(), 2);

        settings.selected_cli = "antigravity".into();
        let agy_only = models_for_selection(&settings, &clis, &all);
        assert_eq!(agy_only.len(), 1);
        assert_eq!(agy_only[0].id, "gemini-2.5-pro");
    }

    #[test]
    fn history_round_trip_preserves_threads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zap_ai_history.json");
        let threads = vec![ZapAiThread {
            key: "12345@s.whatsapp.net".into(),
            title: "Alice".into(),
            messages: vec![ZapAiMessage {
                role: ZapAiRole::User,
                text: "Analyze this chat".into(),
                provider_used: None,
            }],
        }];
        save_history(&path, &threads);
        let loaded = load_history(&path);
        assert_eq!(loaded, threads);
    }
}
