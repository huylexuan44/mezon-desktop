use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCallPipAutoOpen {
    Never,
    OnShare,
    #[default]
    WhenCallWindowInactive,
}

impl VoiceCallPipAutoOpen {
    pub const ALL: [Self; 3] = [Self::Never, Self::OnShare, Self::WhenCallWindowInactive];
}
