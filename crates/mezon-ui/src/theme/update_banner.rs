use gpui::{Background, linear_color_stop, linear_gradient, rgb};

pub fn update_banner_background(hover: bool) -> Background {
    if hover {
        linear_gradient(
            90.,
            linear_color_stop(rgb(0x7c3aed), 0.),
            linear_color_stop(rgb(0xdb2777), 1.),
        )
    } else {
        linear_gradient(
            90.,
            linear_color_stop(rgb(0x8b5cf6), 0.),
            linear_color_stop(rgb(0xec4899), 1.),
        )
    }
}
