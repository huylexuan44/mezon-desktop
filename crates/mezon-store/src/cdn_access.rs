use gpui::{App, AppContext, Context, Entity, Global, Task};

pub struct CdnAccess {
    _watches: Vec<Task<()>>,
}

struct GlobalCdnAccess(Entity<CdnAccess>);
impl Global for GlobalCdnAccess {}

impl CdnAccess {
    pub fn init(cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|cx| Self {
            _watches: mezon_client::cdn_signature::access_changes()
                .into_iter()
                .chain([mezon_client::video_source::hls_copy_changes()])
                .map(|changes| Self::spawn_watch(changes, cx))
                .collect(),
        });
        cx.set_global(GlobalCdnAccess(entity.clone()));
        entity
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalCdnAccess>()
            .map(|global| global.0.clone())
    }

    fn spawn_watch(
        mut changes: tokio::sync::watch::Receiver<u64>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while changes.changed().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
    }
}

pub fn hides_media(url: &str, is_video: bool, viewing_channel: i64) -> bool {
    let Some(source) = mezon_client::cdn_signature::channel_of_url(url) else {
        return false;
    };
    if source == viewing_channel {
        return false;
    }
    mezon_client::cdn_signature::check_access(url);
    mezon_client::cdn_signature::is_denied(url)
        && !(is_video
            && mezon_client::video_source::hls_copy(url)
                == mezon_client::video_source::HlsCopy::Present)
}

#[cfg(test)]
mod tests {
    use super::hides_media;

    #[test]
    fn only_media_from_another_channel_the_viewer_cannot_read_is_hidden() {
        crate::cdn_test_signer::install();
        let denied = "https://cdn.example/1cb164dbdac01001/2108799850765094917_secret.png";
        assert!(futures::executor::block_on(
            mezon_client::cdn_signature::access_denied(denied)
        ));
        assert!(hides_media(denied, false, 0x1cb1_64db_dac0_1000));
        assert!(!hides_media(
            denied,
            false,
            crate::cdn_test_signer::DENIED_CHANNEL
        ));
        assert!(!hides_media(
            "https://cdn.example/1840673171137630208/2097582928409137152.png",
            false,
            0x1cb1_64db_dac0_1000
        ));
    }

    #[test]
    fn a_video_from_a_denied_channel_shows_once_its_hls_copy_is_found() {
        crate::cdn_test_signer::install();
        let video = "https://cdn.mezon.vn/1cb164dbdac01001/2108799850765094918_clip.mp4";
        assert!(futures::executor::block_on(
            mezon_client::cdn_signature::access_denied(video)
        ));
        mezon_client::video_source::remember_hls_copy(video, false);
        assert!(hides_media(video, true, 0x1cb1_64db_dac0_1000));

        mezon_client::video_source::remember_hls_copy(video, true);
        assert!(!hides_media(video, true, 0x1cb1_64db_dac0_1000));
        assert!(hides_media(video, false, 0x1cb1_64db_dac0_1000));
    }
}
