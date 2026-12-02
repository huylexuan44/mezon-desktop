use gpui::{App, SharedString};
use mezon_store::{ClanId, ClanList, UserId};

pub(crate) const FRAMES: [&str; 18] = [
    "edu_1",
    "edu_2",
    "fest_1",
    "fest_2",
    "tech_1",
    "tech_2",
    "mascot_1",
    "mascot_2",
    "nature_1",
    "nature_2",
    "love_1",
    "love_2",
    "fantasy_1",
    "fantasy_2",
    "aesthetic_1",
    "aesthetic_2",
    "food_1",
    "food_2",
];

fn fnv1a32_bytes(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &byte in bytes {
        h ^= u32::from(byte);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub(crate) fn default_frame_for_user(user_id: UserId) -> &'static str {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let mut value = user_id.0.max(0).unsigned_abs();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    FRAMES[(fnv1a32_bytes(&buf[pos..]) as usize) % FRAMES.len()]
}

pub(crate) fn clan_frame_id(pro_plan: bool, frame: i32) -> Option<&'static str> {
    if !pro_plan || frame <= 0 {
        return None;
    }
    let index = usize::try_from(frame).ok()?.checked_sub(1)?;
    FRAMES.get(index).copied()
}

pub(crate) fn clan_frame_for_id(clan_id: ClanId, cx: &App) -> Option<&'static str> {
    ClanList::try_global(cx)
        .and_then(|store| store.read(cx).clan(clan_id).map(|c| (c.pro_plan, c.frame)))
        .and_then(|(pro_plan, frame)| clan_frame_id(pro_plan, frame))
}

pub(crate) fn clan_frame_for_str(clan_id: &str, cx: &App) -> Option<&'static str> {
    clan_frame_for_id(clan_id.parse().ok()?, cx)
}

pub(crate) fn sync_category_frames<T>(
    categories: &mut [T],
    clan_id: impl Fn(&T) -> &str,
    frame: impl Fn(&mut T) -> &mut Option<&'static str>,
    resolve: impl Fn(&str) -> Option<&'static str>,
) -> bool {
    let mut changed = false;
    for cat in categories {
        let next = resolve(clan_id(cat));
        let slot = frame(cat);
        if *slot != next {
            *slot = next;
            changed = true;
        }
    }
    changed
}

pub(crate) fn user_frame_id(pro_plan: bool, frame: i32, user_id: UserId) -> Option<&'static str> {
    if !pro_plan || frame < 0 {
        return None;
    }
    if let Some(index) = usize::try_from(frame)
        .ok()
        .and_then(|value| value.checked_sub(1))
        && let Some(&id) = FRAMES.get(index)
    {
        return Some(id);
    }
    Some(default_frame_for_user(user_id))
}

pub(crate) fn frame_png(id: &str) -> SharedString {
    match id {
        "edu_1" => SharedString::new_static("images/avatar_frames/edu_1.png"),
        "edu_2" => SharedString::new_static("images/avatar_frames/edu_2.png"),
        "fest_1" => SharedString::new_static("images/avatar_frames/fest_1.png"),
        "fest_2" => SharedString::new_static("images/avatar_frames/fest_2.png"),
        "tech_1" => SharedString::new_static("images/avatar_frames/tech_1.png"),
        "tech_2" => SharedString::new_static("images/avatar_frames/tech_2.png"),
        "mascot_1" => SharedString::new_static("images/avatar_frames/mascot_1.png"),
        "mascot_2" => SharedString::new_static("images/avatar_frames/mascot_2.png"),
        "nature_1" => SharedString::new_static("images/avatar_frames/nature_1.png"),
        "nature_2" => SharedString::new_static("images/avatar_frames/nature_2.png"),
        "love_1" => SharedString::new_static("images/avatar_frames/love_1.png"),
        "love_2" => SharedString::new_static("images/avatar_frames/love_2.png"),
        "fantasy_1" => SharedString::new_static("images/avatar_frames/fantasy_1.png"),
        "fantasy_2" => SharedString::new_static("images/avatar_frames/fantasy_2.png"),
        "aesthetic_1" => SharedString::new_static("images/avatar_frames/aesthetic_1.png"),
        "aesthetic_2" => SharedString::new_static("images/avatar_frames/aesthetic_2.png"),
        "food_1" => SharedString::new_static("images/avatar_frames/food_1.png"),
        "food_2" => SharedString::new_static("images/avatar_frames/food_2.png"),
        _ => SharedString::from(format!("images/avatar_frames/{id}.png")),
    }
}

pub(crate) fn frame_png_small(id: &str) -> SharedString {
    match id {
        "edu_1" => SharedString::new_static("images/avatar_frames/small/edu_1.png"),
        "edu_2" => SharedString::new_static("images/avatar_frames/small/edu_2.png"),
        "fest_1" => SharedString::new_static("images/avatar_frames/small/fest_1.png"),
        "fest_2" => SharedString::new_static("images/avatar_frames/small/fest_2.png"),
        "tech_1" => SharedString::new_static("images/avatar_frames/small/tech_1.png"),
        "tech_2" => SharedString::new_static("images/avatar_frames/small/tech_2.png"),
        "mascot_1" => SharedString::new_static("images/avatar_frames/small/mascot_1.png"),
        "mascot_2" => SharedString::new_static("images/avatar_frames/small/mascot_2.png"),
        "nature_1" => SharedString::new_static("images/avatar_frames/small/nature_1.png"),
        "nature_2" => SharedString::new_static("images/avatar_frames/small/nature_2.png"),
        "love_1" => SharedString::new_static("images/avatar_frames/small/love_1.png"),
        "love_2" => SharedString::new_static("images/avatar_frames/small/love_2.png"),
        "fantasy_1" => SharedString::new_static("images/avatar_frames/small/fantasy_1.png"),
        "fantasy_2" => SharedString::new_static("images/avatar_frames/small/fantasy_2.png"),
        "aesthetic_1" => SharedString::new_static("images/avatar_frames/small/aesthetic_1.png"),
        "aesthetic_2" => SharedString::new_static("images/avatar_frames/small/aesthetic_2.png"),
        "food_1" => SharedString::new_static("images/avatar_frames/small/food_1.png"),
        "food_2" => SharedString::new_static("images/avatar_frames/small/food_2.png"),
        _ => SharedString::from(format!("images/avatar_frames/small/{id}.png")),
    }
}

pub(crate) fn frame_webp(id: &str) -> SharedString {
    match id {
        "edu_1" => SharedString::new_static("images/avatar_frames/edu_1.webp"),
        "edu_2" => SharedString::new_static("images/avatar_frames/edu_2.webp"),
        "fest_1" => SharedString::new_static("images/avatar_frames/fest_1.webp"),
        "fest_2" => SharedString::new_static("images/avatar_frames/fest_2.webp"),
        "tech_1" => SharedString::new_static("images/avatar_frames/tech_1.webp"),
        "tech_2" => SharedString::new_static("images/avatar_frames/tech_2.webp"),
        "mascot_1" => SharedString::new_static("images/avatar_frames/mascot_1.webp"),
        "mascot_2" => SharedString::new_static("images/avatar_frames/mascot_2.webp"),
        "nature_1" => SharedString::new_static("images/avatar_frames/nature_1.webp"),
        "nature_2" => SharedString::new_static("images/avatar_frames/nature_2.webp"),
        "love_1" => SharedString::new_static("images/avatar_frames/love_1.webp"),
        "love_2" => SharedString::new_static("images/avatar_frames/love_2.webp"),
        "fantasy_1" => SharedString::new_static("images/avatar_frames/fantasy_1.webp"),
        "fantasy_2" => SharedString::new_static("images/avatar_frames/fantasy_2.webp"),
        "aesthetic_1" => SharedString::new_static("images/avatar_frames/aesthetic_1.webp"),
        "aesthetic_2" => SharedString::new_static("images/avatar_frames/aesthetic_2.webp"),
        "food_1" => SharedString::new_static("images/avatar_frames/food_1.webp"),
        "food_2" => SharedString::new_static("images/avatar_frames/food_2.webp"),
        _ => SharedString::from(format!("images/avatar_frames/{id}.webp")),
    }
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;

    use super::*;

    #[test]
    fn default_frame_matches_fnv1a32_vectors() {
        let cases = [
            ("1775731111020111872", 7usize, "mascot_2"),
            ("1840651530236071936", 1usize, "edu_2"),
            ("0", 3usize, "fest_2"),
            ("1", 4usize, "tech_1"),
            ("2048775084906123264", 13usize, "fantasy_2"),
        ];
        for (user_id, expected_idx, expected_id) in cases {
            assert_eq!(FRAMES[expected_idx], expected_id);
            assert_eq!(
                default_frame_for_user(UserId(user_id.parse().unwrap())),
                expected_id
            );
        }
    }

    #[test]
    fn clan_frame_id_enforces_pro_plan_and_catalog_bounds() {
        assert_eq!(clan_frame_id(false, 5), None);
        assert_eq!(clan_frame_id(true, 0), None);
        assert_eq!(clan_frame_id(true, 1), Some("edu_1"));
        assert_eq!(clan_frame_id(true, 18), Some("food_2"));
        assert_eq!(clan_frame_id(true, 19), None);
        assert_eq!(clan_frame_id(true, -1), None);
    }

    #[test]
    fn user_frame_id_enforces_pro_plan_hidden_explicit_and_automatic_fallback() {
        let id = UserId(1);
        let default = default_frame_for_user(id);
        assert_eq!(user_frame_id(false, 5, id), None);
        assert_eq!(user_frame_id(true, -1, id), None);
        assert_eq!(user_frame_id(true, -5, id), None);
        assert_eq!(user_frame_id(true, 0, id), Some(default));
        assert_eq!(user_frame_id(true, 1, id), Some("edu_1"));
        assert_eq!(user_frame_id(true, 18, id), Some("food_2"));
        assert_eq!(user_frame_id(true, 99, id), Some(default));
    }

    #[test]
    fn default_frame_hashes_the_decimal_id_without_allocating() {
        for raw in [
            0,
            1,
            42,
            9_999_999_999,
            1_775_731_111_020_111_872,
            2_048_775_084_906_123_264,
            i64::MAX,
        ] {
            let expected =
                FRAMES[(fnv1a32_bytes(raw.to_string().as_bytes()) as usize) % FRAMES.len()];
            assert_eq!(default_frame_for_user(UserId(raw)), expected);
        }
    }

    #[test]
    fn every_frame_in_catalog_has_png_and_webp_embedded() {
        use image::AnimationDecoder as _;

        for id in FRAMES {
            let png_path = frame_png(id);
            let png_bytes = crate::util::assets::Assets
                .load(png_path.as_ref())
                .unwrap_or_else(|err| panic!("{png_path}: {err}"))
                .unwrap_or_else(|| panic!("{png_path} missing"));
            assert!(!png_bytes.is_empty(), "{png_path} is empty");
            assert_eq!(
                image::guess_format(&png_bytes).unwrap_or_else(|err| panic!("{png_path}: {err}")),
                image::ImageFormat::Png,
                "{png_path} is not PNG"
            );
            let decoded_png =
                image::load_from_memory_with_format(&png_bytes, image::ImageFormat::Png)
                    .unwrap_or_else(|err| panic!("{png_path}: {err}"));
            assert!(
                decoded_png.width() > 0 && decoded_png.height() > 0,
                "{png_path} has zero dimensions"
            );

            let webp_path = frame_webp(id);
            let webp_bytes = crate::util::assets::Assets
                .load(webp_path.as_ref())
                .unwrap_or_else(|err| panic!("{webp_path}: {err}"))
                .unwrap_or_else(|| panic!("{webp_path} missing"));
            assert!(!webp_bytes.is_empty(), "{webp_path} is empty");
            assert_eq!(
                image::guess_format(&webp_bytes).unwrap_or_else(|err| panic!("{webp_path}: {err}")),
                image::ImageFormat::WebP,
                "{webp_path} is not WebP"
            );
            let mut decoder =
                image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(webp_bytes.as_ref()))
                    .unwrap_or_else(|err| panic!("{webp_path}: {err}"));
            assert!(decoder.has_animation(), "{webp_path} is not animated");
            decoder
                .set_background_color(image::Rgba([0, 0, 0, 0]))
                .unwrap_or_else(|err| panic!("{webp_path}: {err}"));
            let frames: Vec<image::Frame> = decoder
                .into_frames()
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_else(|err| panic!("{webp_path}: {err}"));
            assert!(
                frames.len() > 1,
                "{webp_path} has {} frames, expected > 1",
                frames.len()
            );
            assert!(
                frames[0].buffer().width() > 0 && frames[0].buffer().height() > 0,
                "{webp_path} has zero dimensions"
            );
        }
    }

    #[test]
    fn every_frame_in_catalog_has_96px_small_png_embedded() {
        for id in FRAMES {
            let png_path = frame_png_small(id);
            let png_bytes = crate::util::assets::Assets
                .load(png_path.as_ref())
                .unwrap_or_else(|err| panic!("{png_path}: {err}"))
                .unwrap_or_else(|| panic!("{png_path} missing"));
            assert!(!png_bytes.is_empty(), "{png_path} is empty");
            assert_eq!(
                image::guess_format(&png_bytes).unwrap_or_else(|err| panic!("{png_path}: {err}")),
                image::ImageFormat::Png,
                "{png_path} is not PNG"
            );
            let decoded_png =
                image::load_from_memory_with_format(&png_bytes, image::ImageFormat::Png)
                    .unwrap_or_else(|err| panic!("{png_path}: {err}"));
            assert_eq!(decoded_png.width(), 96, "{png_path} width");
            assert_eq!(decoded_png.height(), 96, "{png_path} height");
        }
    }

    #[test]
    fn sync_category_frames_reports_true_only_when_frame_changes() {
        struct Category {
            clan_id: &'static str,
            frame: Option<&'static str>,
        }

        let mut categories = vec![Category {
            clan_id: "1",
            frame: None,
        }];
        assert!(!sync_category_frames(
            &mut categories,
            |cat| cat.clan_id,
            |cat| &mut cat.frame,
            |_| None,
        ));
        assert!(sync_category_frames(
            &mut categories,
            |cat| cat.clan_id,
            |cat| &mut cat.frame,
            |_| Some("edu_1"),
        ));
        assert_eq!(categories[0].frame, Some("edu_1"));
        assert!(!sync_category_frames(
            &mut categories,
            |cat| cat.clan_id,
            |cat| &mut cat.frame,
            |_| Some("edu_1"),
        ));
    }
}
