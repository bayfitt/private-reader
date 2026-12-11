use serde::{Deserialize, Serialize};

pub const ALPN: &[u8] = b"app/reader-updates/1";
pub const MAX_FRAME: usize = 1024;
pub const MAX_APK_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Release {
    pub version_code: u32,
    pub version_name: String,
    pub size: u64,
    pub sha256: String,
    pub paused: bool,
}

impl Release {
    pub fn valid(&self) -> bool {
        self.version_code > 0
            && self.version_code <= i32::MAX as u32
            && (1..=32).contains(&self.version_name.len())
            && self
                .version_name
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
            && (1..=MAX_APK_BYTES).contains(&self.size)
            && valid_digest(&self.sha256)
    }
}

pub fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Deserialize, Serialize)]
pub enum Request {
    Check,
    Join {
        version: u32,
        sha256: String,
    },
    Fetch {
        version: u32,
        sha256: String,
        offset: u64,
    },
}

#[derive(Debug, Deserialize, Serialize)]
pub enum Reply {
    Release(Release),
    Waiting(u16),
    Ready,
    Stream(u64),
    Unavailable,
    Rejected,
}
