use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCallPipAutoOpen {
    #[default]
    Never,
    WhenSharingScreen,
    WhenSwitchingAway,
    Always,
}

impl VoiceCallPipAutoOpen {
    pub const ALL: [Self; 4] = [
        Self::Never,
        Self::WhenSharingScreen,
        Self::WhenSwitchingAway,
        Self::Always,
    ];

    pub fn opens_when_sharing_screen(self) -> bool {
        matches!(self, Self::WhenSharingScreen | Self::Always)
    }

    pub fn opens_when_switching_away(self) -> bool {
        matches!(self, Self::WhenSwitchingAway | Self::Always)
    }
}

#[cfg(test)]
mod tests {
    use super::VoiceCallPipAutoOpen;

    #[test]
    fn always_covers_both_triggers_and_never_covers_none() {
        let triggers = |mode: VoiceCallPipAutoOpen| {
            (
                mode.opens_when_sharing_screen(),
                mode.opens_when_switching_away(),
            )
        };
        assert_eq!(triggers(VoiceCallPipAutoOpen::Never), (false, false));
        assert_eq!(
            triggers(VoiceCallPipAutoOpen::WhenSharingScreen),
            (true, false)
        );
        assert_eq!(
            triggers(VoiceCallPipAutoOpen::WhenSwitchingAway),
            (false, true)
        );
        assert_eq!(triggers(VoiceCallPipAutoOpen::Always), (true, true));
    }
}
