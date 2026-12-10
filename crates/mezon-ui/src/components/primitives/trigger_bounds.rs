use std::{cell::Cell, rc::Rc};

use gpui::{App, Bounds, MouseDownEvent, Pixels, Window, canvas, prelude::*};

#[derive(Clone, Default)]
pub struct TriggerBounds(Rc<Cell<Option<Bounds<Pixels>>>>);

impl TriggerBounds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self) -> Option<Bounds<Pixels>> {
        self.0.get()
    }

    pub fn tracker(&self) -> impl IntoElement {
        let bounds = self.0.clone();
        canvas(move |frame, _, _| bounds.set(Some(frame)), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
    }

    pub fn dismiss_outside(
        &self,
        on_dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        let bounds = self.0.clone();
        move |event, window, cx| {
            if bounds
                .get()
                .is_some_and(|trigger| trigger.contains(&event.position))
            {
                return;
            }
            on_dismiss(event, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, Window,
        deferred, div, point, prelude::*, px,
    };

    use super::TriggerBounds;

    const TRIGGER: Point<Pixels> = point(px(20.), px(20.));
    const POPUP: Point<Pixels> = point(px(20.), px(80.));
    const OUTSIDE: Point<Pixels> = point(px(400.), px(400.));

    #[derive(Default)]
    struct Probe {
        open: bool,
        picks: usize,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let trigger = div()
                .id("probe-trigger")
                .w_full()
                .h(px(40.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open = !this.open;
                    cx.notify();
                }));
            div()
                .size_full()
                .child(
                    div()
                        .relative()
                        .w(px(200.))
                        .child(trigger)
                        .when(self.open, |wrapper| {
                            let trigger_bounds = TriggerBounds::new();
                            wrapper.child(trigger_bounds.tracker()).child(deferred(
                                div()
                                    .id("probe-popup")
                                    .absolute()
                                    .top_full()
                                    .left_0()
                                    .w_full()
                                    .h(px(100.))
                                    .occlude()
                                    .on_mouse_down_out(trigger_bounds.dismiss_outside(cx.listener(
                                        |this, _, _, cx| {
                                            this.open = false;
                                            cx.notify();
                                        },
                                    )))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.picks += 1;
                                        this.open = false;
                                        cx.notify();
                                    })),
                            ))
                        }),
                )
        }
    }

    fn click(cx: &mut VisualTestContext, position: Point<Pixels>) {
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn clicking_open_trigger_closes_popup(cx: &mut TestAppContext) {
        let (probe, cx) = cx.add_window_view(|_, _| Probe::default());
        click(cx, TRIGGER);
        assert!(probe.read_with(cx, |probe, _| probe.open));
        click(cx, TRIGGER);
        assert!(!probe.read_with(cx, |probe, _| probe.open));
        click(cx, TRIGGER);
        assert!(probe.read_with(cx, |probe, _| probe.open));
    }

    #[gpui::test]
    fn clicking_outside_still_closes_popup(cx: &mut TestAppContext) {
        let (probe, cx) = cx.add_window_view(|_, _| Probe::default());
        click(cx, TRIGGER);
        click(cx, OUTSIDE);
        assert!(!probe.read_with(cx, |probe, _| probe.open));
    }

    #[gpui::test]
    fn clicking_popup_item_still_selects(cx: &mut TestAppContext) {
        let (probe, cx) = cx.add_window_view(|_, _| Probe::default());
        click(cx, TRIGGER);
        click(cx, POPUP);
        probe.read_with(cx, |probe, _| {
            assert!(!probe.open);
            assert_eq!(probe.picks, 1);
        });
    }
}
