use crate::deps;
use crate::logger;
use std::path::PathBuf;
use std::sync::RwLock;

#[derive(Debug, Clone)]
pub struct MediaTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: Option<PathBuf>,
}

static MEDIA_TOOLS: RwLock<Option<MediaTools>> = RwLock::new(None);

pub fn init() -> MediaTools {
    let tools = resolve_media_tools();
    if let Ok(mut guard) = MEDIA_TOOLS.write() {
        *guard = Some(tools.clone());
    }
    tools
}

pub fn tools() -> MediaTools {
    if let Ok(guard) = MEDIA_TOOLS.read() {
        if let Some(tools) = guard.as_ref() {
            return tools.clone();
        }
    }
    init()
}

pub fn refresh() {
    let tools = resolve_media_tools();
    if let Ok(mut guard) = MEDIA_TOOLS.write() {
        *guard = Some(tools);
    }
}

fn resolve_media_tools() -> MediaTools {
    let ffmpeg = deps::resolve_ffmpeg();
    let ffprobe = deps::resolve_ffprobe(&ffmpeg);

    let summary = if let Some(probe) = &ffprobe {
        format!(
            "ffmpeg={} ffprobe={}",
            ffmpeg.display(),
            probe.display()
        )
    } else {
        format!(
            "ffmpeg={} ffprobe=unavailable (using ffmpeg fallback for probing)",
            ffmpeg.display()
        )
    };
    logger::log_info("media_tools", &summary);

    MediaTools { ffmpeg, ffprobe }
}
