use gpui::{AnyWindowHandle, AsyncApp};
use mezon_store::ClanImageMimeType;

use crate::app::shell::Shell;

const UNSUPPORTED_IMAGE_ERROR: &str = "Unsupported image file type";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImagePickLimit {
    pub max_bytes: u64,
    pub bytes_per_mb: u64,
    pub upload_failed_key: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagePickError {
    UnsupportedType,
    TooLarge,
    UploadFailed,
}

impl ImagePickLimit {
    pub fn check(&self, extension: &str, size: Option<u64>) -> Result<(), ImagePickError> {
        if !ClanImageMimeType::is_allowed_extension(extension) {
            return Err(ImagePickError::UnsupportedType);
        }
        match size {
            None => Err(ImagePickError::UploadFailed),
            Some(size) if size > self.max_bytes => Err(ImagePickError::TooLarge),
            Some(_) => Ok(()),
        }
    }

    pub fn size_label(&self) -> String {
        format!("{} MB", self.max_bytes / self.bytes_per_mb)
    }
}

impl ImagePickError {
    pub fn from_upload(error: &str) -> Self {
        if error == UNSUPPORTED_IMAGE_ERROR {
            Self::UnsupportedType
        } else {
            Self::UploadFailed
        }
    }

    pub fn show(
        self,
        limit: &ImagePickLimit,
        locale: &str,
        window: AnyWindowHandle,
        cx: &mut AsyncApp,
    ) {
        let (title, content) = match self {
            Self::UnsupportedType => (
                mezon_i18n::t(locale, "common.onlyImageFiles"),
                mezon_i18n::t(locale, "common.uploadImageTypes").to_string(),
            ),
            Self::TooLarge => (
                mezon_i18n::t(locale, "common.filesTooPowerful"),
                mezon_i18n::t(locale, "common.maxFileSize")
                    .replace("{{sizeLimit}}", &limit.size_label()),
            ),
            Self::UploadFailed => {
                let message = mezon_i18n::t(locale, limit.upload_failed_key);
                cx.update(|cx| {
                    Shell::global(cx).update(cx, |shell, cx| shell.error(message, cx));
                });
                return;
            }
        };
        let _ = window.update(cx, |_, window, cx| {
            Shell::global(cx).update(cx, |shell, cx| {
                shell.show_upload_limit(title, content, window, cx);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, Empty, TestAppContext};

    const LIMIT: ImagePickLimit = ImagePickLimit {
        max_bytes: 2 * 1024 * 1024,
        bytes_per_mb: 1024 * 1024,
        upload_failed_key: "directMessage.editGroup.avatarUploadFailed",
    };

    #[test]
    fn a_file_is_rejected_for_its_type_before_its_size() {
        let too_large = Some(LIMIT.max_bytes + 1);
        assert_eq!(
            LIMIT.check("pdf", too_large),
            Err(ImagePickError::UnsupportedType)
        );
        assert_eq!(
            LIMIT.check("", Some(1)),
            Err(ImagePickError::UnsupportedType)
        );
        assert_eq!(LIMIT.check("png", too_large), Err(ImagePickError::TooLarge));
        assert_eq!(LIMIT.check("png", None), Err(ImagePickError::UploadFailed));
        assert_eq!(LIMIT.check("png", Some(LIMIT.max_bytes)), Ok(()));
        assert_eq!(LIMIT.size_label(), "2 MB");
    }

    #[test]
    fn a_renamed_non_image_is_reported_as_a_wrong_type() {
        let path =
            std::env::temp_dir().join(format!("mezon-fake-image-{}.png", std::process::id()));
        std::fs::write(&path, b"not an image").expect("write temp file");
        let error = mezon_store::validate_clan_image_file(&path, LIMIT.max_bytes)
            .expect_err("non-image bytes must fail");
        let _ = std::fs::remove_file(path);
        assert_eq!(
            ImagePickError::from_upload(&error),
            ImagePickError::UnsupportedType
        );
        assert_eq!(
            ImagePickError::from_upload("network timeout"),
            ImagePickError::UploadFailed
        );
    }

    #[gpui::test]
    fn a_rejected_file_shows_a_popup_and_returns_to_the_modal(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Empty);
        let (shell, modal_id) = cx.update(|cx| {
            crate::router::Router::init(cx);
            let shell = Shell::init(cx);
            let modal = cx.new(|_| Empty);
            let modal_id = modal.entity_id();
            shell.update(cx, |shell, cx| shell.show_modal(modal.into(), cx));
            (shell, modal_id)
        });
        for error in [ImagePickError::TooLarge, ImagePickError::UnsupportedType] {
            error.show(&LIMIT, "en", window.into(), &mut cx.to_async());
            shell.read_with(cx, |shell, _| {
                assert!(shell.modal_view_id().is_some_and(|id| id != modal_id));
                assert!(shell.toast_messages().is_empty());
            });
            window
                .update(cx, |_, window, cx| {
                    shell.update(cx, |shell, cx| shell.dismiss_modal(window, cx));
                })
                .expect("window is open");
            shell.read_with(cx, |shell, _| {
                assert_eq!(shell.modal_view_id(), Some(modal_id));
            });
        }
    }

    #[gpui::test]
    fn a_failed_upload_keeps_the_modal_and_shows_the_surface_toast(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| Empty);
        let (shell, modal_id) = cx.update(|cx| {
            crate::router::Router::init(cx);
            let shell = Shell::init(cx);
            let modal = cx.new(|_| Empty);
            let modal_id = modal.entity_id();
            shell.update(cx, |shell, cx| shell.show_modal(modal.into(), cx));
            (shell, modal_id)
        });
        ImagePickError::UploadFailed.show(&LIMIT, "en", window.into(), &mut cx.to_async());
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.modal_view_id(), Some(modal_id));
            assert_eq!(
                shell.toast_messages(),
                vec![mezon_i18n::t("en", LIMIT.upload_failed_key).to_string()]
            );
        });
    }
}
