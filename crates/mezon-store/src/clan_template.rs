use crate::channel::ChannelType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClanTemplateChannel {
    pub name: &'static str,
    pub channel_type: ChannelType,
    pub private: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClanTemplateSection {
    DefaultCategory(&'static [ClanTemplateChannel]),
    NewCategory {
        name: &'static str,
        channels: &'static [ClanTemplateChannel],
    },
}

impl ClanTemplateSection {
    pub fn channels(&self) -> &'static [ClanTemplateChannel] {
        match self {
            Self::DefaultCategory(channels) | Self::NewCategory { channels, .. } => channels,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClanTemplateError {
    Incomplete,
    Cancelled,
}

pub(crate) async fn build_clan_template(
    sections: &[ClanTemplateSection],
    default_category_id: Option<String>,
    mut create_category: impl AsyncFnMut(&'static str) -> Result<String, ClanTemplateError>,
    mut create_channel: impl AsyncFnMut(String, ClanTemplateChannel) -> Result<(), ClanTemplateError>,
) -> Result<(), ClanTemplateError> {
    let mut outcome = Ok(());
    for section in sections {
        let category_id = match section {
            ClanTemplateSection::DefaultCategory(_) => default_category_id
                .clone()
                .ok_or(ClanTemplateError::Incomplete),
            ClanTemplateSection::NewCategory { name, .. } => create_category(name).await,
        };
        let category_id = match category_id {
            Ok(category_id) => category_id,
            Err(ClanTemplateError::Cancelled) => return Err(ClanTemplateError::Cancelled),
            Err(ClanTemplateError::Incomplete) => {
                outcome = Err(ClanTemplateError::Incomplete);
                continue;
            }
        };
        for channel in section.channels() {
            match create_channel(category_id.clone(), *channel).await {
                Ok(()) => {}
                Err(ClanTemplateError::Cancelled) => return Err(ClanTemplateError::Cancelled),
                Err(ClanTemplateError::Incomplete) => outcome = Err(ClanTemplateError::Incomplete),
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const MEMES: ClanTemplateChannel = ClanTemplateChannel {
        name: "memes",
        channel_type: ChannelType::Text,
        private: false,
    };
    const ADMIN: ClanTemplateChannel = ClanTemplateChannel {
        name: "admin",
        channel_type: ChannelType::Text,
        private: true,
    };
    const LOBBY: ClanTemplateChannel = ClanTemplateChannel {
        name: "Lobby",
        channel_type: ChannelType::Voice,
        private: false,
    };
    const SECTIONS: &[ClanTemplateSection] = &[
        ClanTemplateSection::DefaultCategory(&[MEMES]),
        ClanTemplateSection::NewCategory {
            name: "Private",
            channels: &[ADMIN],
        },
        ClanTemplateSection::NewCategory {
            name: "Voice",
            channels: &[LOBBY],
        },
    ];

    fn build(
        default_category_id: Option<&str>,
        failing: &[(&str, ClanTemplateError)],
    ) -> (Result<(), ClanTemplateError>, Vec<String>) {
        let created = RefCell::new(Vec::new());
        let failure = |name: &str| {
            failing
                .iter()
                .find(|(failing, _)| *failing == name)
                .map_or(Ok(()), |(_, error)| Err(*error))
        };
        let outcome = futures::executor::block_on(build_clan_template(
            SECTIONS,
            default_category_id.map(str::to_string),
            async |name| {
                failure(name)?;
                created.borrow_mut().push(name.to_string());
                Ok(format!("{name}-id"))
            },
            async |category_id, channel| {
                failure(channel.name)?;
                created.borrow_mut().push(format!(
                    "{category_id}/{}/{:?}/{}",
                    channel.name, channel.channel_type, channel.private
                ));
                Ok(())
            },
        ));
        (outcome, created.into_inner())
    }

    #[test]
    fn every_channel_lands_in_its_own_category_in_order() {
        let (outcome, created) = build(Some("general"), &[]);
        assert_eq!(outcome, Ok(()));
        assert_eq!(
            created,
            [
                "general/memes/Text/false",
                "Private",
                "Private-id/admin/Text/true",
                "Voice",
                "Voice-id/Lobby/Voice/false",
            ]
        );
    }

    #[test]
    fn a_failed_channel_is_reported_without_stopping_the_rest() {
        let (outcome, created) =
            build(Some("general"), &[("memes", ClanTemplateError::Incomplete)]);
        assert_eq!(outcome, Err(ClanTemplateError::Incomplete));
        assert_eq!(created.len(), 4);
    }

    #[test]
    fn a_failed_category_never_drops_its_channels_elsewhere() {
        let (outcome, created) = build(
            Some("general"),
            &[("Private", ClanTemplateError::Incomplete)],
        );
        assert_eq!(outcome, Err(ClanTemplateError::Incomplete));
        assert_eq!(
            created,
            [
                "general/memes/Text/false",
                "Voice",
                "Voice-id/Lobby/Voice/false",
            ]
        );
    }

    #[test]
    fn a_missing_default_category_still_builds_the_named_ones() {
        let (outcome, created) = build(None, &[]);
        assert_eq!(outcome, Err(ClanTemplateError::Incomplete));
        assert_eq!(created.len(), 4);
    }

    #[test]
    fn cancelling_stops_at_once() {
        let (outcome, created) = build(Some("general"), &[("admin", ClanTemplateError::Cancelled)]);
        assert_eq!(outcome, Err(ClanTemplateError::Cancelled));
        assert_eq!(created, ["general/memes/Text/false", "Private"]);
    }
}
