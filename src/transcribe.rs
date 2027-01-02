//! On-demand recognition of downloaded voice notes. Only model files are cached.
//! The worker never calls the player or sends any part of the recording over HTTP.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::account::Account;
use crate::model::{AccountId, Content, Message};

/// The four languages in one multilingual pack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Spanish,
    Italian,
    Portuguese,
}

impl Language {
    pub(crate) const ALL: [Self; 4] = [
        Self::English,
        Self::Spanish,
        Self::Italian,
        Self::Portuguese,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Spanish => "Español",
            Self::Italian => "Italiano",
            Self::Portuguese => "Português",
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Spanish => "es",
            Self::Italian => "it",
            Self::Portuguese => "pt",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Start,
    Choose,
    Select(Language),
    Install(Language),
    Cancel,
    Toggle,
    Expand,
    InLanguage(Language),
}

pub(crate) enum State {
    Setup {
        language: Language,
        download: bool,
    },
    Working {
        downloading: bool,
    },
    Failed(Failure),
    Text {
        text: String,
        visible: bool,
        expanded: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Missing,
    Download,
    Audio,
    Silent,
    Busy,
}

#[derive(Default)]
pub(crate) struct Engine {
    language: Language,
    job: Option<Job>,
}

struct Job {
    account: AccountId,
    chat: String,
    message: String,
    path: PathBuf,
    result: Receiver<Result<String, Failure>>,
}

pub(crate) fn voice_path(message: &Message) -> Option<&Path> {
    match &message.content {
        Content::Audio {
            media,
            voice_note: true,
            ..
        } => media.path.as_deref(),
        _ => None,
    }
}

impl Engine {
    pub(crate) fn apply(
        &mut self,
        account: &mut Account,
        chat: &str,
        message: String,
        command: Command,
        cache: &Path,
        wake: impl FnOnce() + Send + 'static,
    ) {
        let Some(conversation) = account.conversations.get_mut(chat) else {
            return;
        };
        let Some(path) = conversation
            .message(&message)
            .and_then(voice_path)
            .map(Path::to_owned)
        else {
            return;
        };
        conversation.rows.remove(&message);
        let states = &mut conversation.transcripts;
        match command {
            Command::Toggle | Command::Expand => {
                if let Some(State::Text {
                    visible, expanded, ..
                }) = states.get_mut(&message)
                {
                    if command == Command::Toggle {
                        *visible = !*visible;
                    } else {
                        *expanded = !*expanded;
                    }
                }
                return;
            }
            Command::Select(value) => {
                if let Some(State::Setup { language, .. }) = states.get_mut(&message) {
                    *language = value;
                }
                return;
            }
            Command::Cancel => {
                states.remove(&message);
                return;
            }
            _ => {}
        }
        if matches!(states.get(&message), Some(State::Working { .. })) {
            return;
        }
        if command == Command::Choose {
            states.insert(
                message,
                State::Setup {
                    language: self.language,
                    download: false,
                },
            );
            return;
        }
        if self.job.is_some() {
            states.insert(message, State::Failed(Failure::Busy));
            return;
        }
        if let Command::Install(language) | Command::InLanguage(language) = command {
            self.language = language;
        }
        let install = matches!(command, Command::Install(_));
        let language = self.language;
        let dir = cache.join("tinyasr");
        let audio = path.clone();
        let (send, result) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("voice-transcribe".into())
            .spawn(move || {
                let _ = send.send(recognize(&dir, &audio, language, install));
                wake();
            });
        if started.is_err() {
            states.insert(message, State::Failed(Failure::Audio));
            return;
        }
        states.insert(
            message.clone(),
            State::Working {
                downloading: install,
            },
        );
        self.job = Some(Job {
            account: account.id.clone(),
            chat: chat.to_owned(),
            message,
            path,
            result,
        });
    }

    /// A removed, replaced or revoked voice note must never regain its transcript.
    pub(crate) fn poll(&mut self, accounts: &mut [Account]) {
        let Some(job) = self.job.as_ref() else { return };
        let output = match job.result.try_recv() {
            Ok(output) => output,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(Failure::Audio),
        };
        let job = self.job.take().expect("polled job");
        let Some(conversation) = accounts
            .iter_mut()
            .find(|a| a.id == job.account)
            .and_then(|a| a.conversations.get_mut(&job.chat))
        else {
            return;
        };
        if !matches!(
            conversation.transcripts.get(&job.message),
            Some(State::Working { .. })
        ) {
            return;
        }
        if conversation.message(&job.message).and_then(voice_path) != Some(job.path.as_path()) {
            conversation.transcripts.remove(&job.message);
            return;
        }
        let state = match output {
            Ok(text) => State::Text {
                text,
                visible: true,
                expanded: false,
            },
            Err(Failure::Missing) => State::Setup {
                language: self.language,
                download: true,
            },
            Err(problem) => State::Failed(problem),
        };
        conversation.rows.remove(&job.message);
        conversation.transcripts.insert(job.message, state);
    }
}

struct Asset {
    file: &'static str,
    bytes: u64,
    hash: &'static str,
}

const ASR: Asset = Asset {
    file: "en-es-it-pt.tzf.gz",
    bytes: 32_201_841,
    hash: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
};
const VAD: Asset = Asset {
    file: "silero_vad.onnx.gz",
    bytes: 1_936_861,
    hash: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
};

impl Asset {
    fn valid(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.bytes
            && crate::settings::hex(&Sha256::digest(bytes)) == self.hash
    }

    fn load(&self, dir: &Path, install: bool) -> Result<Vec<u8>, Failure> {
        let path = dir.join(self.file);
        let mut bytes = Vec::new();
        let cached = std::fs::File::open(&path)
            .and_then(|file| file.take(self.bytes + 1).read_to_end(&mut bytes))
            .is_ok()
            && self.valid(&bytes);
        if !cached {
            // A normal Transcribe click never authorizes a download, even if the
            // user previously installed the pack and then cleared their cache.
            if !install {
                return Err(Failure::Missing);
            }
            const ROOT: &str = "https://raw.githubusercontent.com/dkaraush/tinyasr/c2e03f26442ab2e4b9e14c3919a85eede2f86d84/models";
            bytes = crate::proxy::agent()
                .get(format!("{ROOT}/{}", self.file))
                .config()
                .timeout_global(Some(Duration::from_secs(120)))
                .build()
                .call()
                .and_then(|mut response| {
                    response
                        .body_mut()
                        .with_config()
                        .limit(self.bytes + 1)
                        .read_to_vec()
                })
                .map_err(|_| Failure::Download)?;
            if !self.valid(&bytes) {
                return Err(Failure::Download);
            }
            std::fs::create_dir_all(dir)
                .and_then(|()| fastframe_file::write(&path, &bytes))
                .map_err(|_| Failure::Download)?;
        }
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(bytes.as_slice())
            .read_to_end(&mut plain)
            .map_err(|_| Failure::Download)?;
        Ok(plain)
    }
}

fn recognize(
    dir: &Path,
    audio: &Path,
    language: Language,
    install: bool,
) -> Result<String, Failure> {
    let mut models = tinyasr::Models::load(tinyasr::Files {
        asr: &ASR.load(dir, install)?,
        vad: &VAD.load(dir, install)?,
    })
    .map_err(|_| Failure::Download)?;
    models.set_threads(3);
    let samples = crate::voice::speech_samples(&std::fs::read(audio).map_err(|_| Failure::Audio)?)
        .map_err(|_| Failure::Audio)?;
    let transcription =
        tinyasr::Transcription::new(&models, &samples, &[language.code()], tinyasr::DEFAULT_BEAM);
    drop(samples);
    let mut text = String::new();
    for word in transcription.flatten() {
        if !word.join && !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    if text.trim().is_empty() {
        Err(Failure::Silent)
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_corrupt_models_need_consent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ASR.load(dir.path(), false), Err(Failure::Missing));
        let file = dir.path().join(VAD.file);
        std::fs::write(&file, vec![0; VAD.bytes as usize]).unwrap();
        assert_eq!(VAD.load(dir.path(), false), Err(Failure::Missing));
        assert_eq!(std::fs::metadata(file).unwrap().len(), VAD.bytes);
    }

    #[test]
    fn a_late_transcript_cannot_replace_a_revoked_note() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) =
            crate::app::App::headless(crate::paths::AppDirs::under(dir.path()), Default::default());
        crate::demo::populate(&mut app);
        crate::demo::apply_flags(&mut app, Some("transcription"));
        let chat = app.open_chat.clone().unwrap();
        let id = "entrance.ogg";
        let (send, result) = mpsc::channel();
        let account = app.account_mut();
        let conversation = account.conversations.get_mut(&chat).unwrap();
        let message = conversation.message_mut(id).unwrap();
        let path = voice_path(message).unwrap().to_owned();
        message.content = Content::Revoked;
        conversation
            .transcripts
            .insert(id.into(), State::Working { downloading: false });
        let mut engine = Engine {
            job: Some(Job {
                account: account.id.clone(),
                chat: chat.clone(),
                message: id.into(),
                path,
                result,
            }),
            ..Default::default()
        };
        send.send(Ok("late".into())).unwrap();
        engine.poll(&mut app.accounts);
        assert!(app.conversations[&chat].transcripts.is_empty());
    }

    #[test]
    #[ignore = "requires the two pinned .gz files in ZAPFAST_TINYASR_DIR"]
    fn recognizes_demo_speech_offline() {
        let dir = PathBuf::from(std::env::var_os("ZAPFAST_TINYASR_DIR").unwrap());
        let audio = Path::new("assets/demo/voice");
        for (file, phrase) in [
            ("entrance.ogg", "coffee stand"),
            ("reply.ogg", "five minutes"),
            ("directions.ogg", "the tickets"),
        ] {
            let text = recognize(&dir, &audio.join(file), Language::English, false).unwrap();
            assert!(text.to_ascii_lowercase().contains(phrase));
        }
    }
}
