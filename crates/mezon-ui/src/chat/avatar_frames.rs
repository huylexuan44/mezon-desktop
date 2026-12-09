use std::collections::HashMap;
use std::sync::LazyLock;

use gpui::{App, SharedString};
use mezon_store::{ClanId, ClanList, UserId};

const FRAME_CDN_BASE: &str = "https://cdn.komu.vn/avatar-decorator";

const AUTOMATIC_FRAMES: [&str; 18] = [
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

pub(crate) struct UserFrameGroup {
    pub(crate) folder: &'static str,
    pub(crate) label_key: &'static str,
    pub(crate) frames: &'static [(i32, &'static str)],
}

pub(crate) const USER_FRAME_GROUPS: &[UserFrameGroup] = &[
    UserFrameGroup {
        folder: "cosmos",
        label_key: "setting.profile.proFrame.group.cosmos",
        frames: &[
            (83, "cosmos_twilight_amethyst"),
            (84, "cosmos_twilight"),
            (85, "cosmos_twilight_blue"),
            (86, "cosmos_twilight_dusk"),
            (87, "cosmos_twilight_fuchsia"),
            (88, "cosmos_constellations"),
            (89, "cosmos_constellations_amethyst"),
            (90, "cosmos_constellations_beryl"),
            (91, "cosmos_constellations_fuchsia"),
            (92, "cosmos_nova_surge"),
            (93, "cosmos_moon_blood"),
            (94, "cosmos_moon_dusk"),
            (95, "cosmos_moon_amethyst"),
            (96, "cosmos_moon_blue"),
            (97, "cosmos_planetary_amethyst"),
            (98, "cosmos_planetary_strawberry"),
            (99, "cosmos_planetary_blueberry"),
            (100, "cosmos_comets_blue"),
            (101, "cosmos_comets_amethyst"),
            (102, "cosmos_comets_rose"),
            (103, "cosmos_comets_dusk"),
            (104, "cosmos_solar_flare"),
        ],
    },
    UserFrameGroup {
        folder: "tet",
        label_key: "setting.profile.proFrame.group.tet",
        frames: &[
            (105, "tet27_quat_do"),
            (106, "tet27_ca_chep"),
            (107, "tet27_kim_duong"),
            (108, "tet27_hoa_mai"),
            (109, "tet27_hoa_dao"),
            (110, "tet27_li_xi"),
            (111, "tet27_phao_hoa"),
            (47, "tet_1"),
            (48, "tet_2"),
            (49, "tet_3"),
            (50, "tet_4"),
            (51, "tet_5"),
            (52, "tet_6"),
            (53, "tet_7"),
            (54, "tet_8"),
            (55, "tet_9"),
            (56, "tet_10"),
            (57, "tet_11"),
            (58, "tet_12"),
            (71, "lx_1"),
            (72, "lx_2"),
            (73, "lx_3"),
            (74, "lx_4"),
        ],
    },
    UserFrameGroup {
        folder: "xmas",
        label_key: "setting.profile.proFrame.group.xmas",
        frames: &[
            (112, "xmas_polar_bear"),
            (113, "xmas_string_lights"),
            (114, "xmas_pine_ribbon"),
            (115, "xmas_santa_sleigh"),
            (116, "xmas_wreath"),
            (117, "xmas_snowglobe"),
            (118, "xmas_aurora"),
            (119, "xmas_antlers"),
            (43, "xmas_1"),
            (44, "xmas_2"),
            (45, "xmas_3"),
            (46, "xmas_4"),
        ],
    },
    UserFrameGroup {
        folder: "avengers_doomsday",
        label_key: "setting.profile.proFrame.group.avengers_doomsday",
        frames: &[
            (120, "doom_ironman"),
            (121, "doom_thor"),
            (122, "doom_portal"),
            (123, "doom_shield"),
            (124, "doom_spiderweb"),
            (125, "doom_symbiote"),
            (126, "doom_torch_nova"),
            (127, "doom_mask"),
        ],
    },
    UserFrameGroup {
        folder: "birthday",
        label_key: "setting.profile.proFrame.group.birthday",
        frames: &[
            (128, "bday_gift_ribbon"),
            (129, "bday_showtime"),
            (130, "bday_magic_wand"),
            (131, "bday_sparklers"),
            (132, "bday_cake"),
            (133, "bday_confetti"),
            (134, "bday_balloons"),
            (135, "bday_crown"),
        ],
    },
    UserFrameGroup {
        folder: "zodiac",
        label_key: "setting.profile.proFrame.group.zodiac",
        frames: &[
            (136, "zodiac_ty"),
            (137, "zodiac_suu"),
            (138, "zodiac_dan"),
            (139, "zodiac_mao"),
            (140, "zodiac_thin"),
            (141, "zodiac_ti"),
            (142, "zodiac_ngo"),
            (143, "zodiac_mui"),
            (144, "zodiac_than"),
            (145, "zodiac_dau"),
            (146, "zodiac_tuat"),
            (147, "zodiac_hoi"),
        ],
    },
    UserFrameGroup {
        folder: "legend",
        label_key: "setting.profile.proFrame.group.legend",
        frames: &[
            (23, "element_1"),
            (24, "element_2"),
            (25, "element_3"),
            (27, "legend_1"),
            (30, "legend_4"),
            (64, "fan_6"),
            (65, "fan_7"),
            (68, "mo_2"),
            (70, "mo_4"),
            (75, "bv_1"),
            (77, "bv_3"),
            (78, "bv_4"),
        ],
    },
    UserFrameGroup {
        folder: "basic",
        label_key: "setting.profile.proFrame.group.basic",
        frames: &[
            (1, "edu_1"),
            (2, "edu_2"),
            (3, "fest_1"),
            (4, "fest_2"),
            (5, "tech_1"),
            (6, "tech_2"),
            (7, "mascot_1"),
            (8, "mascot_2"),
            (9, "nature_1"),
            (10, "nature_2"),
            (11, "love_1"),
            (12, "love_2"),
            (13, "fantasy_1"),
            (14, "fantasy_2"),
            (15, "aesthetic_1"),
            (16, "aesthetic_2"),
            (17, "food_1"),
            (18, "food_2"),
        ],
    },
    UserFrameGroup {
        folder: "it",
        label_key: "setting.profile.proFrame.group.it",
        frames: &[(79, "it_hk"), (80, "it_dev"), (81, "it_qa"), (82, "it_ds")],
    },
];

pub(crate) const CLAN_FRAMES: [&str; 30] = [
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
    "clan_doomsday_crest",
    "clan_multiverse_core",
    "clan_tet27_crest",
    "clan_tet27_lanterns",
    "clan_xmas_crest",
    "clan_bday_crest",
];

static USER_FRAME_BY_VALUE: LazyLock<HashMap<i32, &'static str>> = LazyLock::new(|| {
    USER_FRAME_GROUPS
        .iter()
        .flat_map(|group| group.frames.iter().copied())
        .collect()
});

struct FrameUrls {
    png: SharedString,
    png_small: SharedString,
    webp: SharedString,
}

impl FrameUrls {
    fn new(folder: &str, id: &str) -> Self {
        Self {
            png: format!("{FRAME_CDN_BASE}/{folder}/{id}.png").into(),
            png_small: format!("{FRAME_CDN_BASE}/{folder}/small/{id}.png").into(),
            webp: format!("{FRAME_CDN_BASE}/{folder}/{id}.webp").into(),
        }
    }
}

static FRAME_URLS: LazyLock<HashMap<&'static str, FrameUrls>> = LazyLock::new(|| {
    let user_frames = USER_FRAME_GROUPS.iter().flat_map(|group| {
        group
            .frames
            .iter()
            .map(|&(_, id)| (id, FrameUrls::new(group.folder, id)))
    });
    let clan_only_frames = CLAN_FRAMES[AUTOMATIC_FRAMES.len()..]
        .iter()
        .map(|&id| (id, FrameUrls::new("clan_vip", id)));
    user_frames.chain(clan_only_frames).collect()
});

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
    AUTOMATIC_FRAMES[(fnv1a32_bytes(&buf[pos..]) as usize) % AUTOMATIC_FRAMES.len()]
}

pub(crate) fn clan_frame_id(pro_plan: bool, frame: i32) -> Option<&'static str> {
    if !pro_plan || frame <= 0 {
        return None;
    }
    let index = usize::try_from(frame).ok()?.checked_sub(1)?;
    CLAN_FRAMES.get(index).copied()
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

pub(crate) fn user_frame_by_value(frame: i32) -> Option<&'static str> {
    USER_FRAME_BY_VALUE.get(&frame).copied()
}

pub(crate) fn user_frame_id(pro_plan: bool, frame: i32, user_id: UserId) -> Option<&'static str> {
    if !pro_plan || frame < 0 {
        return None;
    }
    Some(user_frame_by_value(frame).unwrap_or_else(|| default_frame_for_user(user_id)))
}

pub(crate) fn frame_png(id: &str) -> SharedString {
    FRAME_URLS
        .get(id)
        .map(|urls| urls.png.clone())
        .unwrap_or_default()
}

pub(crate) fn frame_png_small(id: &str) -> SharedString {
    FRAME_URLS
        .get(id)
        .map(|urls| urls.png_small.clone())
        .unwrap_or_default()
}

pub(crate) fn frame_webp(id: &str) -> SharedString {
    FRAME_URLS
        .get(id)
        .map(|urls| urls.webp.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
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
            assert_eq!(AUTOMATIC_FRAMES[expected_idx], expected_id);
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
        assert_eq!(clan_frame_id(true, 19), Some("clan_1"));
        assert_eq!(clan_frame_id(true, 24), Some("clan_6"));
        assert_eq!(clan_frame_id(true, 25), Some("clan_doomsday_crest"));
        assert_eq!(clan_frame_id(true, 26), Some("clan_multiverse_core"));
        assert_eq!(clan_frame_id(true, 27), Some("clan_tet27_crest"));
        assert_eq!(clan_frame_id(true, 28), Some("clan_tet27_lanterns"));
        assert_eq!(clan_frame_id(true, 29), Some("clan_xmas_crest"));
        assert_eq!(clan_frame_id(true, 30), Some("clan_bday_crest"));
        assert_eq!(clan_frame_id(true, 31), None);
        assert_eq!(clan_frame_id(true, -1), None);
    }

    #[test]
    fn clan_catalog_starts_with_the_user_catalog() {
        assert_eq!(CLAN_FRAMES.len(), 30);
        assert_eq!(&CLAN_FRAMES[..AUTOMATIC_FRAMES.len()], &AUTOMATIC_FRAMES);
    }

    #[test]
    fn user_catalog_keeps_the_original_eighteen_first() {
        assert_eq!(
            AUTOMATIC_FRAMES,
            [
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
            ]
        );
        assert_eq!(USER_FRAME_GROUPS.len(), 9);
        let folders: Vec<&str> = USER_FRAME_GROUPS.iter().map(|g| g.folder).collect();
        assert_eq!(
            folders,
            [
                "cosmos",
                "tet",
                "xmas",
                "avengers_doomsday",
                "birthday",
                "zodiac",
                "legend",
                "basic",
                "it",
            ]
        );
        let label_keys: Vec<&str> = USER_FRAME_GROUPS.iter().map(|g| g.label_key).collect();
        assert_eq!(
            label_keys,
            [
                "setting.profile.proFrame.group.cosmos",
                "setting.profile.proFrame.group.tet",
                "setting.profile.proFrame.group.xmas",
                "setting.profile.proFrame.group.avengers_doomsday",
                "setting.profile.proFrame.group.birthday",
                "setting.profile.proFrame.group.zodiac",
                "setting.profile.proFrame.group.legend",
                "setting.profile.proFrame.group.basic",
                "setting.profile.proFrame.group.it",
            ]
        );
        let counts: Vec<usize> = USER_FRAME_GROUPS.iter().map(|g| g.frames.len()).collect();
        assert_eq!(counts, [22, 23, 12, 8, 8, 12, 12, 18, 4]);

        let basic_group = USER_FRAME_GROUPS
            .iter()
            .find(|g| g.folder == "basic")
            .expect("basic group");
        let basic_ids: Vec<&str> = basic_group.frames.iter().map(|&(_, id)| id).collect();
        assert_eq!(basic_ids, AUTOMATIC_FRAMES);
        let basic_values: Vec<i32> = basic_group.frames.iter().map(|&(v, _)| v).collect();
        assert_eq!(basic_values, (1..=18).collect::<Vec<_>>());

        let all_frames: Vec<(i32, &str)> = USER_FRAME_GROUPS
            .iter()
            .flat_map(|g| g.frames.iter().copied())
            .collect();
        assert_eq!(all_frames.len(), 119);
        let unique_ids: std::collections::HashSet<&str> =
            all_frames.iter().map(|&(_, id)| id).collect();
        assert_eq!(unique_ids.len(), 119);
        let unique_values: std::collections::HashSet<i32> =
            all_frames.iter().map(|&(v, _)| v).collect();
        assert_eq!(unique_values.len(), 119);

        for &(value, id) in &all_frames {
            assert_eq!(user_frame_by_value(value), Some(id));
        }
        for value in -10..=160 {
            if !unique_values.contains(&value) {
                assert_eq!(user_frame_by_value(value), None);
            }
        }
        for (value, id) in [
            (1, "edu_1"),
            (18, "food_2"),
            (43, "xmas_1"),
            (46, "xmas_4"),
            (47, "tet_1"),
            (58, "tet_12"),
            (71, "lx_1"),
            (74, "lx_4"),
            (23, "element_1"),
            (65, "fan_7"),
            (70, "mo_4"),
            (78, "bv_4"),
            (79, "it_hk"),
            (82, "it_ds"),
            (83, "cosmos_twilight_amethyst"),
            (104, "cosmos_solar_flare"),
            (105, "tet27_quat_do"),
            (111, "tet27_phao_hoa"),
            (112, "xmas_polar_bear"),
            (119, "xmas_antlers"),
            (120, "doom_ironman"),
            (127, "doom_mask"),
            (128, "bday_gift_ribbon"),
            (135, "bday_crown"),
            (136, "zodiac_ty"),
            (147, "zodiac_hoi"),
        ] {
            assert_eq!(user_frame_by_value(value), Some(id));
        }
    }

    #[test]
    fn user_frame_id_enforces_pro_plan_hidden_explicit_and_automatic_fallback() {
        let id = UserId(1);
        let default = default_frame_for_user(id);
        assert_eq!(user_frame_id(false, 5, id), None);
        assert_eq!(user_frame_id(true, -1, id), None);
        assert_eq!(user_frame_id(true, -5, id), None);
        assert_eq!(user_frame_id(true, 0, id), Some(default));
        for (value, expected) in [
            (1, "edu_1"),
            (18, "food_2"),
            (43, "xmas_1"),
            (46, "xmas_4"),
            (47, "tet_1"),
            (58, "tet_12"),
            (71, "lx_1"),
            (74, "lx_4"),
            (23, "element_1"),
            (65, "fan_7"),
            (70, "mo_4"),
            (78, "bv_4"),
            (79, "it_hk"),
            (82, "it_ds"),
            (83, "cosmos_twilight_amethyst"),
            (99, "cosmos_planetary_blueberry"),
            (147, "zodiac_hoi"),
        ] {
            assert_eq!(user_frame_id(true, value, id), Some(expected));
        }
        for retired in [19, 22, 26, 42, 59, 69, 76] {
            assert_eq!(user_frame_id(true, retired, id), Some(default));
        }
        assert_eq!(user_frame_id(true, 148, id), Some(default));
        assert_eq!(user_frame_id(true, 999, id), Some(default));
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
            let expected = AUTOMATIC_FRAMES
                [(fnv1a32_bytes(raw.to_string().as_bytes()) as usize) % AUTOMATIC_FRAMES.len()];
            assert_eq!(default_frame_for_user(UserId(raw)), expected);
        }
    }

    #[test]
    fn frame_urls_match_cdn_catalog_table() {
        assert_eq!(
            frame_png("cosmos_twilight").as_ref(),
            "https://cdn.komu.vn/avatar-decorator/cosmos/cosmos_twilight.png"
        );
        assert_eq!(
            frame_png_small("edu_1").as_ref(),
            "https://cdn.komu.vn/avatar-decorator/basic/small/edu_1.png"
        );
        assert_eq!(
            frame_webp("clan_bday_crest").as_ref(),
            "https://cdn.komu.vn/avatar-decorator/clan_vip/clan_bday_crest.webp"
        );
        for group in USER_FRAME_GROUPS {
            for &(_, id) in group.frames {
                assert_eq!(
                    frame_png(id).as_ref(),
                    format!("{FRAME_CDN_BASE}/{}/{id}.png", group.folder)
                );
                assert_eq!(
                    frame_png_small(id).as_ref(),
                    format!("{FRAME_CDN_BASE}/{}/small/{id}.png", group.folder)
                );
                assert_eq!(
                    frame_webp(id).as_ref(),
                    format!("{FRAME_CDN_BASE}/{}/{id}.webp", group.folder)
                );
            }
        }
        for &id in &CLAN_FRAMES[..AUTOMATIC_FRAMES.len()] {
            assert_eq!(
                frame_png(id).as_ref(),
                format!("{FRAME_CDN_BASE}/basic/{id}.png")
            );
            assert_eq!(
                frame_png_small(id).as_ref(),
                format!("{FRAME_CDN_BASE}/basic/small/{id}.png")
            );
            assert_eq!(
                frame_webp(id).as_ref(),
                format!("{FRAME_CDN_BASE}/basic/{id}.webp")
            );
        }
        for &id in &CLAN_FRAMES[AUTOMATIC_FRAMES.len()..] {
            assert_eq!(
                frame_png(id).as_ref(),
                format!("{FRAME_CDN_BASE}/clan_vip/{id}.png")
            );
            assert_eq!(
                frame_png_small(id).as_ref(),
                format!("{FRAME_CDN_BASE}/clan_vip/small/{id}.png")
            );
            assert_eq!(
                frame_webp(id).as_ref(),
                format!("{FRAME_CDN_BASE}/clan_vip/{id}.webp")
            );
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
