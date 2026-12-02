use gpui::{App, SharedString};
use mezon_store::{ClanId, ClanList, UserId};

const AUTOMATIC_FRAME_COUNT: usize = 18;

pub(crate) const FRAMES: [&str; 82] = [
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
    "cyber_1",
    "cyber_2",
    "cyber_3",
    "cyber_4",
    "element_1",
    "element_2",
    "element_3",
    "element_4",
    "legend_1",
    "legend_2",
    "legend_3",
    "legend_4",
    "royal_1",
    "royal_2",
    "royal_3",
    "royal_4",
    "acc_1",
    "acc_2",
    "acc_3",
    "acc_4",
    "space_1",
    "space_2",
    "space_3",
    "space_4",
    "xmas_1",
    "xmas_2",
    "xmas_3",
    "xmas_4",
    "tet_1",
    "tet_2",
    "tet_3",
    "tet_4",
    "tet_5",
    "tet_6",
    "tet_7",
    "tet_8",
    "tet_9",
    "tet_10",
    "tet_11",
    "tet_12",
    "fan_1",
    "fan_2",
    "fan_3",
    "fan_4",
    "fan_5",
    "fan_6",
    "fan_7",
    "fan_8",
    "mo_1",
    "mo_2",
    "mo_3",
    "mo_4",
    "lx_1",
    "lx_2",
    "lx_3",
    "lx_4",
    "bv_1",
    "bv_2",
    "bv_3",
    "bv_4",
    "it_hk",
    "it_dev",
    "it_qa",
    "it_ds",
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
    FRAMES[(fnv1a32_bytes(&buf[pos..]) as usize) % AUTOMATIC_FRAME_COUNT]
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
        "clan_1" => SharedString::new_static("images/avatar_frames/clan_1.png"),
        "clan_2" => SharedString::new_static("images/avatar_frames/clan_2.png"),
        "clan_3" => SharedString::new_static("images/avatar_frames/clan_3.png"),
        "clan_4" => SharedString::new_static("images/avatar_frames/clan_4.png"),
        "clan_5" => SharedString::new_static("images/avatar_frames/clan_5.png"),
        "clan_6" => SharedString::new_static("images/avatar_frames/clan_6.png"),
        "cyber_1" => SharedString::new_static("images/avatar_frames/cyber_1.png"),
        "cyber_2" => SharedString::new_static("images/avatar_frames/cyber_2.png"),
        "cyber_3" => SharedString::new_static("images/avatar_frames/cyber_3.png"),
        "cyber_4" => SharedString::new_static("images/avatar_frames/cyber_4.png"),
        "element_1" => SharedString::new_static("images/avatar_frames/element_1.png"),
        "element_2" => SharedString::new_static("images/avatar_frames/element_2.png"),
        "element_3" => SharedString::new_static("images/avatar_frames/element_3.png"),
        "element_4" => SharedString::new_static("images/avatar_frames/element_4.png"),
        "legend_1" => SharedString::new_static("images/avatar_frames/legend_1.png"),
        "legend_2" => SharedString::new_static("images/avatar_frames/legend_2.png"),
        "legend_3" => SharedString::new_static("images/avatar_frames/legend_3.png"),
        "legend_4" => SharedString::new_static("images/avatar_frames/legend_4.png"),
        "royal_1" => SharedString::new_static("images/avatar_frames/royal_1.png"),
        "royal_2" => SharedString::new_static("images/avatar_frames/royal_2.png"),
        "royal_3" => SharedString::new_static("images/avatar_frames/royal_3.png"),
        "royal_4" => SharedString::new_static("images/avatar_frames/royal_4.png"),
        "acc_1" => SharedString::new_static("images/avatar_frames/acc_1.png"),
        "acc_2" => SharedString::new_static("images/avatar_frames/acc_2.png"),
        "acc_3" => SharedString::new_static("images/avatar_frames/acc_3.png"),
        "acc_4" => SharedString::new_static("images/avatar_frames/acc_4.png"),
        "space_1" => SharedString::new_static("images/avatar_frames/space_1.png"),
        "space_2" => SharedString::new_static("images/avatar_frames/space_2.png"),
        "space_3" => SharedString::new_static("images/avatar_frames/space_3.png"),
        "space_4" => SharedString::new_static("images/avatar_frames/space_4.png"),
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
        "fan_1" => SharedString::new_static("images/avatar_frames/fan_1.png"),
        "fan_2" => SharedString::new_static("images/avatar_frames/fan_2.png"),
        "fan_3" => SharedString::new_static("images/avatar_frames/fan_3.png"),
        "fan_4" => SharedString::new_static("images/avatar_frames/fan_4.png"),
        "fan_5" => SharedString::new_static("images/avatar_frames/fan_5.png"),
        "fan_6" => SharedString::new_static("images/avatar_frames/fan_6.png"),
        "fan_7" => SharedString::new_static("images/avatar_frames/fan_7.png"),
        "fan_8" => SharedString::new_static("images/avatar_frames/fan_8.png"),
        "mo_1" => SharedString::new_static("images/avatar_frames/mo_1.png"),
        "mo_2" => SharedString::new_static("images/avatar_frames/mo_2.png"),
        "mo_3" => SharedString::new_static("images/avatar_frames/mo_3.png"),
        "mo_4" => SharedString::new_static("images/avatar_frames/mo_4.png"),
        "lx_1" => SharedString::new_static("images/avatar_frames/lx_1.png"),
        "lx_2" => SharedString::new_static("images/avatar_frames/lx_2.png"),
        "lx_3" => SharedString::new_static("images/avatar_frames/lx_3.png"),
        "lx_4" => SharedString::new_static("images/avatar_frames/lx_4.png"),
        "bv_1" => SharedString::new_static("images/avatar_frames/bv_1.png"),
        "bv_2" => SharedString::new_static("images/avatar_frames/bv_2.png"),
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
        "cyber_1" => SharedString::new_static("images/avatar_frames/small/cyber_1.png"),
        "cyber_2" => SharedString::new_static("images/avatar_frames/small/cyber_2.png"),
        "cyber_3" => SharedString::new_static("images/avatar_frames/small/cyber_3.png"),
        "cyber_4" => SharedString::new_static("images/avatar_frames/small/cyber_4.png"),
        "element_1" => SharedString::new_static("images/avatar_frames/small/element_1.png"),
        "element_2" => SharedString::new_static("images/avatar_frames/small/element_2.png"),
        "element_3" => SharedString::new_static("images/avatar_frames/small/element_3.png"),
        "element_4" => SharedString::new_static("images/avatar_frames/small/element_4.png"),
        "legend_1" => SharedString::new_static("images/avatar_frames/small/legend_1.png"),
        "legend_2" => SharedString::new_static("images/avatar_frames/small/legend_2.png"),
        "legend_3" => SharedString::new_static("images/avatar_frames/small/legend_3.png"),
        "legend_4" => SharedString::new_static("images/avatar_frames/small/legend_4.png"),
        "royal_1" => SharedString::new_static("images/avatar_frames/small/royal_1.png"),
        "royal_2" => SharedString::new_static("images/avatar_frames/small/royal_2.png"),
        "royal_3" => SharedString::new_static("images/avatar_frames/small/royal_3.png"),
        "royal_4" => SharedString::new_static("images/avatar_frames/small/royal_4.png"),
        "acc_1" => SharedString::new_static("images/avatar_frames/small/acc_1.png"),
        "acc_2" => SharedString::new_static("images/avatar_frames/small/acc_2.png"),
        "acc_3" => SharedString::new_static("images/avatar_frames/small/acc_3.png"),
        "acc_4" => SharedString::new_static("images/avatar_frames/small/acc_4.png"),
        "space_1" => SharedString::new_static("images/avatar_frames/small/space_1.png"),
        "space_2" => SharedString::new_static("images/avatar_frames/small/space_2.png"),
        "space_3" => SharedString::new_static("images/avatar_frames/small/space_3.png"),
        "space_4" => SharedString::new_static("images/avatar_frames/small/space_4.png"),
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
        "fan_1" => SharedString::new_static("images/avatar_frames/small/fan_1.png"),
        "fan_2" => SharedString::new_static("images/avatar_frames/small/fan_2.png"),
        "fan_3" => SharedString::new_static("images/avatar_frames/small/fan_3.png"),
        "fan_4" => SharedString::new_static("images/avatar_frames/small/fan_4.png"),
        "fan_5" => SharedString::new_static("images/avatar_frames/small/fan_5.png"),
        "fan_6" => SharedString::new_static("images/avatar_frames/small/fan_6.png"),
        "fan_7" => SharedString::new_static("images/avatar_frames/small/fan_7.png"),
        "fan_8" => SharedString::new_static("images/avatar_frames/small/fan_8.png"),
        "mo_1" => SharedString::new_static("images/avatar_frames/small/mo_1.png"),
        "mo_2" => SharedString::new_static("images/avatar_frames/small/mo_2.png"),
        "mo_3" => SharedString::new_static("images/avatar_frames/small/mo_3.png"),
        "mo_4" => SharedString::new_static("images/avatar_frames/small/mo_4.png"),
        "lx_1" => SharedString::new_static("images/avatar_frames/small/lx_1.png"),
        "lx_2" => SharedString::new_static("images/avatar_frames/small/lx_2.png"),
        "lx_3" => SharedString::new_static("images/avatar_frames/small/lx_3.png"),
        "lx_4" => SharedString::new_static("images/avatar_frames/small/lx_4.png"),
        "bv_1" => SharedString::new_static("images/avatar_frames/small/bv_1.png"),
        "bv_2" => SharedString::new_static("images/avatar_frames/small/bv_2.png"),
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
        "cyber_1" => SharedString::new_static("images/avatar_frames/cyber_1.webp"),
        "cyber_2" => SharedString::new_static("images/avatar_frames/cyber_2.webp"),
        "cyber_3" => SharedString::new_static("images/avatar_frames/cyber_3.webp"),
        "cyber_4" => SharedString::new_static("images/avatar_frames/cyber_4.webp"),
        "element_1" => SharedString::new_static("images/avatar_frames/element_1.webp"),
        "element_2" => SharedString::new_static("images/avatar_frames/element_2.webp"),
        "element_3" => SharedString::new_static("images/avatar_frames/element_3.webp"),
        "element_4" => SharedString::new_static("images/avatar_frames/element_4.webp"),
        "legend_1" => SharedString::new_static("images/avatar_frames/legend_1.webp"),
        "legend_2" => SharedString::new_static("images/avatar_frames/legend_2.webp"),
        "legend_3" => SharedString::new_static("images/avatar_frames/legend_3.webp"),
        "legend_4" => SharedString::new_static("images/avatar_frames/legend_4.webp"),
        "royal_1" => SharedString::new_static("images/avatar_frames/royal_1.webp"),
        "royal_2" => SharedString::new_static("images/avatar_frames/royal_2.webp"),
        "royal_3" => SharedString::new_static("images/avatar_frames/royal_3.webp"),
        "royal_4" => SharedString::new_static("images/avatar_frames/royal_4.webp"),
        "acc_1" => SharedString::new_static("images/avatar_frames/acc_1.webp"),
        "acc_2" => SharedString::new_static("images/avatar_frames/acc_2.webp"),
        "acc_3" => SharedString::new_static("images/avatar_frames/acc_3.webp"),
        "acc_4" => SharedString::new_static("images/avatar_frames/acc_4.webp"),
        "space_1" => SharedString::new_static("images/avatar_frames/space_1.webp"),
        "space_2" => SharedString::new_static("images/avatar_frames/space_2.webp"),
        "space_3" => SharedString::new_static("images/avatar_frames/space_3.webp"),
        "space_4" => SharedString::new_static("images/avatar_frames/space_4.webp"),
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
        "fan_1" => SharedString::new_static("images/avatar_frames/fan_1.webp"),
        "fan_2" => SharedString::new_static("images/avatar_frames/fan_2.webp"),
        "fan_3" => SharedString::new_static("images/avatar_frames/fan_3.webp"),
        "fan_4" => SharedString::new_static("images/avatar_frames/fan_4.webp"),
        "fan_5" => SharedString::new_static("images/avatar_frames/fan_5.webp"),
        "fan_6" => SharedString::new_static("images/avatar_frames/fan_6.webp"),
        "fan_7" => SharedString::new_static("images/avatar_frames/fan_7.webp"),
        "fan_8" => SharedString::new_static("images/avatar_frames/fan_8.webp"),
        "mo_1" => SharedString::new_static("images/avatar_frames/mo_1.webp"),
        "mo_2" => SharedString::new_static("images/avatar_frames/mo_2.webp"),
        "mo_3" => SharedString::new_static("images/avatar_frames/mo_3.webp"),
        "mo_4" => SharedString::new_static("images/avatar_frames/mo_4.webp"),
        "lx_1" => SharedString::new_static("images/avatar_frames/lx_1.webp"),
        "lx_2" => SharedString::new_static("images/avatar_frames/lx_2.webp"),
        "lx_3" => SharedString::new_static("images/avatar_frames/lx_3.webp"),
        "lx_4" => SharedString::new_static("images/avatar_frames/lx_4.webp"),
        "bv_1" => SharedString::new_static("images/avatar_frames/bv_1.webp"),
        "bv_2" => SharedString::new_static("images/avatar_frames/bv_2.webp"),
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
        assert_eq!(clan_frame_id(true, 19), Some("clan_1"));
        assert_eq!(clan_frame_id(true, 24), Some("clan_6"));
        assert_eq!(clan_frame_id(true, 25), None);
        assert_eq!(clan_frame_id(true, -1), None);
    }

    #[test]
    fn clan_catalog_starts_with_the_user_catalog() {
        assert_eq!(CLAN_FRAMES.len(), 24);
        assert_eq!(
            &CLAN_FRAMES[..AUTOMATIC_FRAME_COUNT],
            &FRAMES[..AUTOMATIC_FRAME_COUNT]
        );
    }

    #[test]
    fn user_catalog_keeps_the_original_eighteen_first() {
        assert_eq!(FRAMES.len(), 82);
        assert_eq!(
            &FRAMES[..18],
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
        let unique: std::collections::HashSet<&str> = FRAMES.into_iter().collect();
        assert_eq!(unique.len(), FRAMES.len());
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
        assert_eq!(user_frame_id(true, 19, id), Some("cyber_1"));
        assert_eq!(user_frame_id(true, 82, id), Some("it_ds"));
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
            let expected = FRAMES
                [(fnv1a32_bytes(raw.to_string().as_bytes()) as usize) % AUTOMATIC_FRAME_COUNT];
            assert_eq!(default_frame_for_user(UserId(raw)), expected);
        }
    }

    #[test]
    fn clan_only_frames_have_png_embedded() {
        for id in &CLAN_FRAMES[AUTOMATIC_FRAME_COUNT..] {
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

    #[test]
    fn every_frame_in_catalog_has_96px_small_png_embedded() {
        for id in FRAMES.iter().chain(&CLAN_FRAMES[AUTOMATIC_FRAME_COUNT..]) {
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
