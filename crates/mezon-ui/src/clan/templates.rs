use mezon_store::{ChannelType, ClanTemplateChannel, ClanTemplateSection};

use crate::components::primitives::IconName;

pub(crate) struct TemplateEntry {
    pub(crate) icon: IconName,
    pub(crate) key: &'static str,
    pub(crate) sections: &'static [ClanTemplateSection],
}

const fn text(name: &'static str) -> ClanTemplateChannel {
    ClanTemplateChannel {
        name,
        channel_type: ChannelType::Text,
        private: false,
    }
}

const fn private_text(name: &'static str) -> ClanTemplateChannel {
    ClanTemplateChannel {
        name,
        channel_type: ChannelType::Text,
        private: true,
    }
}

const fn voice(name: &'static str) -> ClanTemplateChannel {
    ClanTemplateChannel {
        name,
        channel_type: ChannelType::Voice,
        private: false,
    }
}

pub(crate) static TEMPLATES: &[TemplateEntry] = &[
    TemplateEntry {
        icon: IconName::Gamepad,
        key: "clan.clanTemplateModal.gamingTemplate",
        sections: &[
            ClanTemplateSection::DefaultCategory(&[
                text("clips-highlights"),
                text("looking-for-group"),
            ]),
            ClanTemplateSection::NewCategory {
                name: "Private Channels",
                channels: &[private_text("admin-chat")],
            },
            ClanTemplateSection::NewCategory {
                name: "Voice Channels",
                channels: &[voice("Lobby"), voice("Gaming")],
            },
        ],
    },
    TemplateEntry {
        icon: IconName::Friends,
        key: "clan.clanTemplateModal.friendsTemplate",
        sections: &[
            ClanTemplateSection::DefaultCategory(&[text("memes"), text("photos")]),
            ClanTemplateSection::NewCategory {
                name: "Private Channels",
                channels: &[private_text("private-chat")],
            },
            ClanTemplateSection::NewCategory {
                name: "Voice Channels",
                channels: &[voice("Lounge"), voice("Stream Room")],
            },
        ],
    },
    TemplateEntry {
        icon: IconName::Members,
        key: "clan.clanTemplateModal.studyGroupTemplate",
        sections: &[
            ClanTemplateSection::DefaultCategory(&[
                text("homework-help"),
                text("session-planning"),
                text("off-topic"),
            ]),
            ClanTemplateSection::NewCategory {
                name: "Private Channels",
                channels: &[private_text("private-chat")],
            },
            ClanTemplateSection::NewCategory {
                name: "Voice Channels",
                channels: &[
                    voice("Lounge"),
                    voice("Study Room 1"),
                    voice("Study Room 2"),
                ],
            },
        ],
    },
    TemplateEntry {
        icon: IconName::School,
        key: "clan.clanTemplateModal.schoolClubTemplate",
        sections: &[
            ClanTemplateSection::DefaultCategory(&[text("meeting-plans"), text("off-topic")]),
            ClanTemplateSection::NewCategory {
                name: "Private Channels",
                channels: &[private_text("private-chat")],
            },
            ClanTemplateSection::NewCategory {
                name: "Voice Channels",
                channels: &[
                    voice("Lounge"),
                    voice("Meeting Room 1"),
                    voice("Meeting Room 2"),
                ],
            },
        ],
    },
    TemplateEntry {
        icon: IconName::Community,
        key: "clan.clanTemplateModal.localCommunityTemplate",
        sections: &[
            ClanTemplateSection::DefaultCategory(&[
                text("events"),
                text("introductions"),
                text("resources"),
            ]),
            ClanTemplateSection::NewCategory {
                name: "Private Channels",
                channels: &[private_text("private-chat")],
            },
            ClanTemplateSection::NewCategory {
                name: "Voice Channels",
                channels: &[voice("Lounge"), voice("Meeting Room")],
            },
        ],
    },
    TemplateEntry {
        icon: IconName::Palette,
        key: "clan.clanTemplateModal.artistsCreatorsTemplate",
        sections: &[
            ClanTemplateSection::DefaultCategory(&[text("showcase"), text("ideas-and-feedback")]),
            ClanTemplateSection::NewCategory {
                name: "Private Channels",
                channels: &[private_text("private-chat")],
            },
            ClanTemplateSection::NewCategory {
                name: "Voice Channels",
                channels: &[
                    voice("Lounge"),
                    voice("Community Hangout"),
                    voice("Stream Room"),
                ],
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use mezon_store::{channel_supports_private, validate_category_name, validate_channel_name};
    use std::collections::HashSet;

    #[test]
    fn every_template_can_be_created_as_written() {
        for template in TEMPLATES {
            assert!(!template.sections.is_empty(), "{}", template.key);
            let mut categories = HashSet::new();
            for section in template.sections {
                if let ClanTemplateSection::NewCategory { name, .. } = section {
                    assert_eq!(validate_category_name(name).as_deref(), Ok(*name));
                    assert!(categories.insert(name.to_lowercase()), "{name}");
                }
                let mut channels = HashSet::new();
                assert!(!section.channels().is_empty(), "{}", template.key);
                for channel in section.channels() {
                    assert_eq!(
                        validate_channel_name(channel.name).as_deref(),
                        Ok(channel.name)
                    );
                    assert!(channels.insert(channel.name.to_lowercase()));
                    assert!(!channel.private || channel_supports_private(channel.channel_type));
                }
            }
        }
    }
}
