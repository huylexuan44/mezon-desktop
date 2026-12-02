use gpui::SharedString;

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

pub(crate) const CLAN_FRAMES: [&str; 24] = [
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
    "clan_1",
    "clan_2",
    "clan_3",
    "clan_4",
    "clan_5",
    "clan_6",
];

fn fnv1a32(input: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &byte in input.as_bytes() {
        h ^= u32::from(byte);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub(crate) fn default_frame_for_user(user_id: &str) -> &'static str {
    FRAMES[(fnv1a32(user_id) as usize) % FRAMES.len()]
}

pub(crate) fn clan_frame_id(pro_plan: bool, frame: i32) -> Option<&'static str> {
    if !pro_plan || frame <= 0 {
        return None;
    }
    let index = usize::try_from(frame).ok()?.checked_sub(1)?;
    CLAN_FRAMES.get(index).copied()
}

pub(crate) fn user_frame_id(pro_plan: bool, frame: i32, user_id: &str) -> Option<&'static str> {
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
        "clan_1" => SharedString::new_static("images/avatar_frames/clan_1.png"),
        "clan_2" => SharedString::new_static("images/avatar_frames/clan_2.png"),
        "clan_3" => SharedString::new_static("images/avatar_frames/clan_3.png"),
        "clan_4" => SharedString::new_static("images/avatar_frames/clan_4.png"),
        "clan_5" => SharedString::new_static("images/avatar_frames/clan_5.png"),
        "clan_6" => SharedString::new_static("images/avatar_frames/clan_6.png"),
        _ => SharedString::from(format!("images/avatar_frames/{id}.png")),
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
            assert_eq!(default_frame_for_user(user_id), expected_id);
        }
    }

    #[test]
    fn clan_frame_id_enforces_pro_plan_and_catalog_bounds() {
        assert_eq!(clan_frame_id(false, 5), None);
        assert_eq!(clan_frame_id(true, 0), None);
        assert_eq!(clan_frame_id(true, 1), Some("edu_1"));
        assert_eq!(clan_frame_id(true, 18), Some("food_2"));
        assert_eq!(clan_frame_id(true, 19), Some("clan_1"));
        assert_eq!(clan_frame_id(true, 24), Some("clan_6"));
        assert_eq!(clan_frame_id(true, 25), None);
        assert_eq!(clan_frame_id(true, -1), None);
    }

    #[test]
    fn clan_catalog_starts_with_the_user_catalog() {
        assert_eq!(CLAN_FRAMES.len(), 24);
        assert_eq!(&CLAN_FRAMES[..FRAMES.len()], &FRAMES);
    }

    #[test]
    fn user_frame_id_enforces_pro_plan_hidden_explicit_and_automatic_fallback() {
        let default = default_frame_for_user("1");
        assert_eq!(user_frame_id(false, 5, "1"), None);
        assert_eq!(user_frame_id(true, -1, "1"), None);
        assert_eq!(user_frame_id(true, -5, "1"), None);
        assert_eq!(user_frame_id(true, 0, "1"), Some(default));
        assert_eq!(user_frame_id(true, 1, "1"), Some("edu_1"));
        assert_eq!(user_frame_id(true, 18, "1"), Some("food_2"));
        assert_eq!(user_frame_id(true, 99, "1"), Some(default));
    }

    #[test]
    fn clan_only_frames_have_png_embedded() {
        for id in &CLAN_FRAMES[FRAMES.len()..] {
            let png_path = frame_png(id);
            let png_bytes = crate::util::assets::Assets
                .load(png_path.as_ref())
                .unwrap_or_else(|err| panic!("{png_path}: {err}"))
                .unwrap_or_else(|| panic!("{png_path} missing"));
            let decoded = image::load_from_memory_with_format(&png_bytes, image::ImageFormat::Png)
                .unwrap_or_else(|err| panic!("{png_path}: {err}"));
            assert_eq!(
                (decoded.width(), decoded.height()),
                (192, 192),
                "{png_path}"
            );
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
}
