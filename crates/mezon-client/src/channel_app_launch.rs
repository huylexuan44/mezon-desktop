use url::Url;

pub struct ChannelAppLaunchParams<'a> {
    pub web_app_data: &'a str,
    pub clan_id: &'a str,
    pub clan_name: Option<&'a str>,
}

fn parse_launchable_app_url(app_url: &str) -> Option<Url> {
    let url = Url::parse(app_url).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

pub fn is_launchable_app_url(app_url: &str) -> bool {
    parse_launchable_app_url(app_url).is_some()
}

pub fn build_channel_app_url(app_url: &str, params: ChannelAppLaunchParams<'_>) -> Option<String> {
    let mut url = parse_launchable_app_url(app_url)?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("data", params.web_app_data);
        pairs.append_pair("clanId", params.clan_id);
        if let Some(clan_name) = params.clan_name.filter(|name| !name.is_empty()) {
            pairs.append_pair("clanName", clan_name);
        }
    }
    Some(url.to_string())
}

pub fn encode_url_param(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_query_params_to_valid_url() {
        let url = build_channel_app_url(
            "https://app.example.com/path",
            ChannelAppLaunchParams {
                web_app_data: "hash123",
                clan_id: "42",
                clan_name: Some("My Clan"),
            },
        )
        .expect("expected Some");
        assert!(url.contains("data=hash123"));
        assert!(url.contains("clanId=42"));
        assert!(url.contains("clanName=My+Clan") || url.contains("clanName=My%20Clan"));
    }

    #[test]
    fn rejects_non_http_and_unparsable_urls() {
        for bad_url in [
            "mailto:user@example.com",
            "javascript:alert(1)",
            "not-a-url",
            "",
        ] {
            assert!(!is_launchable_app_url(bad_url));
            assert_eq!(
                build_channel_app_url(
                    bad_url,
                    ChannelAppLaunchParams {
                        web_app_data: "hash",
                        clan_id: "1",
                        clan_name: None,
                    },
                ),
                None
            );
        }
    }

    #[test]
    fn accepts_uppercase_http_scheme() {
        assert!(is_launchable_app_url("HTTP://Example.com/x"));
        let url = build_channel_app_url(
            "HTTP://Example.com/x",
            ChannelAppLaunchParams {
                web_app_data: "hash",
                clan_id: "1",
                clan_name: None,
            },
        )
        .expect("expected Some");
        assert!(url.starts_with("http://example.com/x?"));
        assert!(url.contains("data=hash"));
        assert!(url.contains("clanId=1"));
    }
}
