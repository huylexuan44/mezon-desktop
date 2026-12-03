use gpui::{App, SharedString};
use mezon_store::{ClanId, ClanList, UserId};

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
    pub(crate) label_key: &'static str,
    pub(crate) frames: &'static [(i32, &'static str)],
}

pub(crate) const USER_FRAME_GROUPS: &[UserFrameGroup] = &[
    UserFrameGroup {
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
        label_key: "setting.profile.proFrame.group.tet",
        frames: &[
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
        label_key: "setting.profile.proFrame.group.xmas",
        frames: &[
            (43, "xmas_1"),
            (44, "xmas_2"),
            (45, "xmas_3"),
            (46, "xmas_4"),
        ],
    },
    UserFrameGroup {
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
        label_key: "setting.profile.proFrame.group.it",
        frames: &[(79, "it_hk"), (80, "it_dev"), (81, "it_qa"), (82, "it_ds")],
    },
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
    match frame {
        1 => Some("edu_1"),
        2 => Some("edu_2"),
        3 => Some("fest_1"),
        4 => Some("fest_2"),
        5 => Some("tech_1"),
        6 => Some("tech_2"),
        7 => Some("mascot_1"),
        8 => Some("mascot_2"),
        9 => Some("nature_1"),
        10 => Some("nature_2"),
        11 => Some("love_1"),
        12 => Some("love_2"),
        13 => Some("fantasy_1"),
        14 => Some("fantasy_2"),
        15 => Some("aesthetic_1"),
        16 => Some("aesthetic_2"),
        17 => Some("food_1"),
        18 => Some("food_2"),
        43 => Some("xmas_1"),
        44 => Some("xmas_2"),
        45 => Some("xmas_3"),
        46 => Some("xmas_4"),
        47 => Some("tet_1"),
        48 => Some("tet_2"),
        49 => Some("tet_3"),
        50 => Some("tet_4"),
        51 => Some("tet_5"),
        52 => Some("tet_6"),
        53 => Some("tet_7"),
        54 => Some("tet_8"),
        55 => Some("tet_9"),
        56 => Some("tet_10"),
        57 => Some("tet_11"),
        58 => Some("tet_12"),
        71 => Some("lx_1"),
        72 => Some("lx_2"),
        73 => Some("lx_3"),
        74 => Some("lx_4"),
        23 => Some("element_1"),
        24 => Some("element_2"),
        25 => Some("element_3"),
        27 => Some("legend_1"),
        30 => Some("legend_4"),
        64 => Some("fan_6"),
        65 => Some("fan_7"),
        68 => Some("mo_2"),
        70 => Some("mo_4"),
        75 => Some("bv_1"),
        77 => Some("bv_3"),
        78 => Some("bv_4"),
        79 => Some("it_hk"),
        80 => Some("it_dev"),
        81 => Some("it_qa"),
        82 => Some("it_ds"),
        _ => None,
    }
}

pub(crate) fn user_frame_id(pro_plan: bool, frame: i32, user_id: UserId) -> Option<&'static str> {
    if !pro_plan || frame < 0 {
        return None;
    }
    Some(user_frame_by_value(frame).unwrap_or_else(|| default_frame_for_user(user_id)))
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
        "xmas_1" => SharedString::new_static("images/avatar_frames/xmas_1.png"),
        "xmas_2" => SharedString::new_static("images/avatar_frames/xmas_2.png"),
        "xmas_3" => SharedString::new_static("images/avatar_frames/xmas_3.png"),
        "xmas_4" => SharedString::new_static("images/avatar_frames/xmas_4.png"),
        "tet_1" => SharedString::new_static("images/avatar_frames/tet_1.png"),
        "tet_2" => SharedString::new_static("images/avatar_frames/tet_2.png"),
        "tet_3" => SharedString::new_static("images/avatar_frames/tet_3.png"),
        "tet_4" => SharedString::new_static("images/avatar_frames/tet_4.png"),
        "tet_5" => SharedString::new_static("images/avatar_frames/tet_5.png"),
        "tet_6" => SharedString::new_static("images/avatar_frames/tet_6.png"),
        "tet_7" => SharedString::new_static("images/avatar_frames/tet_7.png"),
        "tet_8" => SharedString::new_static("images/avatar_frames/tet_8.png"),
        "tet_9" => SharedString::new_static("images/avatar_frames/tet_9.png"),
        "tet_10" => SharedString::new_static("images/avatar_frames/tet_10.png"),
        "tet_11" => SharedString::new_static("images/avatar_frames/tet_11.png"),
        "tet_12" => SharedString::new_static("images/avatar_frames/tet_12.png"),
        "lx_1" => SharedString::new_static("images/avatar_frames/lx_1.png"),
        "lx_2" => SharedString::new_static("images/avatar_frames/lx_2.png"),
        "lx_3" => SharedString::new_static("images/avatar_frames/lx_3.png"),
        "lx_4" => SharedString::new_static("images/avatar_frames/lx_4.png"),
        "element_1" => SharedString::new_static("images/avatar_frames/element_1.png"),
        "element_2" => SharedString::new_static("images/avatar_frames/element_2.png"),
        "element_3" => SharedString::new_static("images/avatar_frames/element_3.png"),
        "legend_1" => SharedString::new_static("images/avatar_frames/legend_1.png"),
        "legend_4" => SharedString::new_static("images/avatar_frames/legend_4.png"),
        "fan_6" => SharedString::new_static("images/avatar_frames/fan_6.png"),
        "fan_7" => SharedString::new_static("images/avatar_frames/fan_7.png"),
        "mo_2" => SharedString::new_static("images/avatar_frames/mo_2.png"),
        "mo_4" => SharedString::new_static("images/avatar_frames/mo_4.png"),
        "bv_1" => SharedString::new_static("images/avatar_frames/bv_1.png"),
        "bv_3" => SharedString::new_static("images/avatar_frames/bv_3.png"),
        "bv_4" => SharedString::new_static("images/avatar_frames/bv_4.png"),
        "it_hk" => SharedString::new_static("images/avatar_frames/it_hk.png"),
        "it_dev" => SharedString::new_static("images/avatar_frames/it_dev.png"),
        "it_qa" => SharedString::new_static("images/avatar_frames/it_qa.png"),
        "it_ds" => SharedString::new_static("images/avatar_frames/it_ds.png"),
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
        "clan_1" => SharedString::new_static("images/avatar_frames/small/clan_1.png"),
        "clan_2" => SharedString::new_static("images/avatar_frames/small/clan_2.png"),
        "clan_3" => SharedString::new_static("images/avatar_frames/small/clan_3.png"),
        "clan_4" => SharedString::new_static("images/avatar_frames/small/clan_4.png"),
        "clan_5" => SharedString::new_static("images/avatar_frames/small/clan_5.png"),
        "clan_6" => SharedString::new_static("images/avatar_frames/small/clan_6.png"),
        "xmas_1" => SharedString::new_static("images/avatar_frames/small/xmas_1.png"),
        "xmas_2" => SharedString::new_static("images/avatar_frames/small/xmas_2.png"),
        "xmas_3" => SharedString::new_static("images/avatar_frames/small/xmas_3.png"),
        "xmas_4" => SharedString::new_static("images/avatar_frames/small/xmas_4.png"),
        "tet_1" => SharedString::new_static("images/avatar_frames/small/tet_1.png"),
        "tet_2" => SharedString::new_static("images/avatar_frames/small/tet_2.png"),
        "tet_3" => SharedString::new_static("images/avatar_frames/small/tet_3.png"),
        "tet_4" => SharedString::new_static("images/avatar_frames/small/tet_4.png"),
        "tet_5" => SharedString::new_static("images/avatar_frames/small/tet_5.png"),
        "tet_6" => SharedString::new_static("images/avatar_frames/small/tet_6.png"),
        "tet_7" => SharedString::new_static("images/avatar_frames/small/tet_7.png"),
        "tet_8" => SharedString::new_static("images/avatar_frames/small/tet_8.png"),
        "tet_9" => SharedString::new_static("images/avatar_frames/small/tet_9.png"),
        "tet_10" => SharedString::new_static("images/avatar_frames/small/tet_10.png"),
        "tet_11" => SharedString::new_static("images/avatar_frames/small/tet_11.png"),
        "tet_12" => SharedString::new_static("images/avatar_frames/small/tet_12.png"),
        "lx_1" => SharedString::new_static("images/avatar_frames/small/lx_1.png"),
        "lx_2" => SharedString::new_static("images/avatar_frames/small/lx_2.png"),
        "lx_3" => SharedString::new_static("images/avatar_frames/small/lx_3.png"),
        "lx_4" => SharedString::new_static("images/avatar_frames/small/lx_4.png"),
        "element_1" => SharedString::new_static("images/avatar_frames/small/element_1.png"),
        "element_2" => SharedString::new_static("images/avatar_frames/small/element_2.png"),
        "element_3" => SharedString::new_static("images/avatar_frames/small/element_3.png"),
        "legend_1" => SharedString::new_static("images/avatar_frames/small/legend_1.png"),
        "legend_4" => SharedString::new_static("images/avatar_frames/small/legend_4.png"),
        "fan_6" => SharedString::new_static("images/avatar_frames/small/fan_6.png"),
        "fan_7" => SharedString::new_static("images/avatar_frames/small/fan_7.png"),
        "mo_2" => SharedString::new_static("images/avatar_frames/small/mo_2.png"),
        "mo_4" => SharedString::new_static("images/avatar_frames/small/mo_4.png"),
        "bv_1" => SharedString::new_static("images/avatar_frames/small/bv_1.png"),
        "bv_3" => SharedString::new_static("images/avatar_frames/small/bv_3.png"),
        "bv_4" => SharedString::new_static("images/avatar_frames/small/bv_4.png"),
        "it_hk" => SharedString::new_static("images/avatar_frames/small/it_hk.png"),
        "it_dev" => SharedString::new_static("images/avatar_frames/small/it_dev.png"),
        "it_qa" => SharedString::new_static("images/avatar_frames/small/it_qa.png"),
        "it_ds" => SharedString::new_static("images/avatar_frames/small/it_ds.png"),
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
        "xmas_1" => SharedString::new_static("images/avatar_frames/xmas_1.webp"),
        "xmas_2" => SharedString::new_static("images/avatar_frames/xmas_2.webp"),
        "xmas_3" => SharedString::new_static("images/avatar_frames/xmas_3.webp"),
        "xmas_4" => SharedString::new_static("images/avatar_frames/xmas_4.webp"),
        "tet_1" => SharedString::new_static("images/avatar_frames/tet_1.webp"),
        "tet_2" => SharedString::new_static("images/avatar_frames/tet_2.webp"),
        "tet_3" => SharedString::new_static("images/avatar_frames/tet_3.webp"),
        "tet_4" => SharedString::new_static("images/avatar_frames/tet_4.webp"),
        "tet_5" => SharedString::new_static("images/avatar_frames/tet_5.webp"),
        "tet_6" => SharedString::new_static("images/avatar_frames/tet_6.webp"),
        "tet_7" => SharedString::new_static("images/avatar_frames/tet_7.webp"),
        "tet_8" => SharedString::new_static("images/avatar_frames/tet_8.webp"),
        "tet_9" => SharedString::new_static("images/avatar_frames/tet_9.webp"),
        "tet_10" => SharedString::new_static("images/avatar_frames/tet_10.webp"),
        "tet_11" => SharedString::new_static("images/avatar_frames/tet_11.webp"),
        "tet_12" => SharedString::new_static("images/avatar_frames/tet_12.webp"),
        "lx_1" => SharedString::new_static("images/avatar_frames/lx_1.webp"),
        "lx_2" => SharedString::new_static("images/avatar_frames/lx_2.webp"),
        "lx_3" => SharedString::new_static("images/avatar_frames/lx_3.webp"),
        "lx_4" => SharedString::new_static("images/avatar_frames/lx_4.webp"),
        "element_1" => SharedString::new_static("images/avatar_frames/element_1.webp"),
        "element_2" => SharedString::new_static("images/avatar_frames/element_2.webp"),
        "element_3" => SharedString::new_static("images/avatar_frames/element_3.webp"),
        "legend_1" => SharedString::new_static("images/avatar_frames/legend_1.webp"),
        "legend_4" => SharedString::new_static("images/avatar_frames/legend_4.webp"),
        "fan_6" => SharedString::new_static("images/avatar_frames/fan_6.webp"),
        "fan_7" => SharedString::new_static("images/avatar_frames/fan_7.webp"),
        "mo_2" => SharedString::new_static("images/avatar_frames/mo_2.webp"),
        "mo_4" => SharedString::new_static("images/avatar_frames/mo_4.webp"),
        "bv_1" => SharedString::new_static("images/avatar_frames/bv_1.webp"),
        "bv_3" => SharedString::new_static("images/avatar_frames/bv_3.webp"),
        "bv_4" => SharedString::new_static("images/avatar_frames/bv_4.webp"),
        "it_hk" => SharedString::new_static("images/avatar_frames/it_hk.webp"),
        "it_dev" => SharedString::new_static("images/avatar_frames/it_dev.webp"),
        "it_qa" => SharedString::new_static("images/avatar_frames/it_qa.webp"),
        "it_ds" => SharedString::new_static("images/avatar_frames/it_ds.webp"),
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
        assert_eq!(clan_frame_id(true, 25), None);
        assert_eq!(clan_frame_id(true, -1), None);
    }

    #[test]
    fn clan_catalog_starts_with_the_user_catalog() {
        assert_eq!(CLAN_FRAMES.len(), 24);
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
        assert_eq!(USER_FRAME_GROUPS.len(), 5);
        let label_keys: Vec<&str> = USER_FRAME_GROUPS.iter().map(|g| g.label_key).collect();
        assert_eq!(
            label_keys,
            [
                "setting.profile.proFrame.group.basic",
                "setting.profile.proFrame.group.tet",
                "setting.profile.proFrame.group.xmas",
                "setting.profile.proFrame.group.legend",
                "setting.profile.proFrame.group.it",
            ]
        );
        let counts: Vec<usize> = USER_FRAME_GROUPS.iter().map(|g| g.frames.len()).collect();
        assert_eq!(counts, [18, 16, 4, 12, 4]);

        let basic_ids: Vec<&str> = USER_FRAME_GROUPS[0]
            .frames
            .iter()
            .map(|&(_, id)| id)
            .collect();
        assert_eq!(basic_ids, AUTOMATIC_FRAMES);
        let basic_values: Vec<i32> = USER_FRAME_GROUPS[0]
            .frames
            .iter()
            .map(|&(v, _)| v)
            .collect();
        assert_eq!(basic_values, (1..=18).collect::<Vec<_>>());

        let all_frames: Vec<(i32, &str)> = USER_FRAME_GROUPS
            .iter()
            .flat_map(|g| g.frames.iter().copied())
            .collect();
        assert_eq!(all_frames.len(), 54);
        let unique_ids: std::collections::HashSet<&str> =
            all_frames.iter().map(|&(_, id)| id).collect();
        assert_eq!(unique_ids.len(), 54);
        let unique_values: std::collections::HashSet<i32> =
            all_frames.iter().map(|&(v, _)| v).collect();
        assert_eq!(unique_values.len(), 54);

        for &(value, id) in &all_frames {
            assert_eq!(user_frame_by_value(value), Some(id));
        }
        for value in -10..=100 {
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
        ] {
            assert_eq!(user_frame_id(true, value, id), Some(expected));
        }
        for retired in [19, 22, 26, 42, 59, 69, 76] {
            assert_eq!(user_frame_id(true, retired, id), Some(default));
        }
        assert_eq!(user_frame_id(true, 83, id), Some(default));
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
            let expected = AUTOMATIC_FRAMES
                [(fnv1a32_bytes(raw.to_string().as_bytes()) as usize) % AUTOMATIC_FRAMES.len()];
            assert_eq!(default_frame_for_user(UserId(raw)), expected);
        }
    }

    #[test]
    fn clan_only_frames_have_png_embedded() {
        for id in &CLAN_FRAMES[AUTOMATIC_FRAMES.len()..] {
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

        for &(_, id) in USER_FRAME_GROUPS.iter().flat_map(|g| g.frames.iter()) {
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
        for id in USER_FRAME_GROUPS
            .iter()
            .flat_map(|g| g.frames.iter().map(|&(_, id)| id))
            .chain(CLAN_FRAMES[AUTOMATIC_FRAMES.len()..].iter().copied())
        {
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
