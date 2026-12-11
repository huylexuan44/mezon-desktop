use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCallPipAutoOpen {
    #[default]
    Never,
    #[serde(alias = "when_sharing_screen", alias = "when_switching_away")]
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VoiceCallPipBounds {
    #[serde(default)]
    pub display_id: Option<u64>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl VoiceCallPipAutoOpen {
    pub const ALL: [Self; 2] = [Self::Never, Self::Always];
}

#[cfg(test)]
mod tests {
    use super::VoiceCallPipAutoOpen;

    #[test]
    fn a_trigger_removed_from_the_dropdown_reads_back_as_always() {
        for saved in ["\"when_sharing_screen\"", "\"when_switching_away\""] {
            let mode: VoiceCallPipAutoOpen = serde_json::from_str(saved).expect("legacy mode");
            assert_eq!(mode, VoiceCallPipAutoOpen::Always);
        }
    }
}
