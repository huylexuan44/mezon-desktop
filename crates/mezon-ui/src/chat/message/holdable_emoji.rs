use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Context, Div, ElementId, IntoElement, MouseButton, RenderOnce, Stateful, Task, Window,
    div, prelude::*,
};

const HOLD_DURATION: Duration = Duration::from_millis(500);

type EmojiHandler = Box<dyn Fn(&mut App) + 'static>;

#[derive(Default)]
struct HoldState {
    pending: Option<Task<()>>,
    held: bool,
}

impl HoldState {
    fn press(&mut self, on_hold: impl Fn(&mut App) + 'static, cx: &mut Context<Self>) {
        self.held = false;
        self.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.held = true;
                on_hold(cx);
            });
        }));
    }

    fn cancel(&mut self) {
        self.pending = None;
    }

    fn release(&mut self) -> bool {
        self.cancel();
        !std::mem::take(&mut self.held)
    }
}

#[derive(IntoElement)]
pub(crate) struct HoldableEmoji {
    id: ElementId,
    button: Stateful<Div>,
    on_click: EmojiHandler,
    on_hold: EmojiHandler,
}

impl HoldableEmoji {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        button: Stateful<Div>,
        on_click: impl Fn(&mut App) + 'static,
        on_hold: impl Fn(&mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            button,
            on_click: Box::new(on_click),
            on_hold: Box::new(on_hold),
        }
    }
}

impl RenderOnce for HoldableEmoji {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| HoldState::default());
        let press_state = state.clone();
        let click_state = state.clone();
        let on_click = self.on_click;
        let on_hold = Rc::new(self.on_hold);

        div()
            .id(self.id)
            .on_hover(move |hovered, _, cx| {
                if !*hovered {
                    state.update(cx, |state, _| state.cancel());
                }
            })
            .child(
                self.button
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let on_hold = on_hold.clone();
                        press_state.update(cx, |state, cx| {
                            state.press(move |cx| on_hold(cx), cx);
                        });
                    })
                    .on_click(move |_, _, cx| {
                        if click_state.update(cx, |state, _| state.release()) {
                            on_click(cx);
                        }
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point, px};
    use std::cell::Cell;

    const INSIDE: Point<Pixels> = point(px(10.), px(10.));
    const OUTSIDE: Point<Pixels> = point(px(200.), px(200.));

    #[derive(Clone, Default)]
    struct Calls {
        clicks: Rc<Cell<usize>>,
        holds: Rc<Cell<usize>>,
    }

    impl Calls {
        fn counts(&self) -> (usize, usize) {
            (self.clicks.get(), self.holds.get())
        }
    }

    struct Host {
        calls: Calls,
        visible: bool,
    }

    impl gpui::Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.calls.clicks.clone();
            let holds = self.calls.holds.clone();
            div()
                .size_full()
                .flex()
                .items_start()
                .when(self.visible, |d| {
                    d.child(HoldableEmoji::new(
                        "hold",
                        div().id("emoji").size(px(24.)),
                        move |_| clicks.set(clicks.get() + 1),
                        move |_| holds.set(holds.get() + 1),
                    ))
                })
        }
    }

    fn open(cx: &mut TestAppContext) -> (gpui::Entity<Host>, Calls, &mut VisualTestContext) {
        let calls = Calls::default();
        let host_calls = calls.clone();
        let (host, cx) = cx.add_window_view(move |_, _| Host {
            calls: host_calls,
            visible: true,
        });
        cx.run_until_parked();
        cx.simulate_mouse_move(INSIDE, None, Modifiers::default());
        (host, calls, cx)
    }

    fn press(cx: &mut VisualTestContext) {
        cx.simulate_mouse_down(INSIDE, MouseButton::Left, Modifiers::default());
    }

    fn release(cx: &mut VisualTestContext, position: Point<Pixels>) {
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    }

    fn wait(cx: &mut VisualTestContext, duration: Duration) {
        cx.executor().advance_clock(duration);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_short_press_clicks_and_never_holds(cx: &mut TestAppContext) {
        let (_host, calls, cx) = open(cx);
        press(cx);
        wait(cx, HOLD_DURATION / 2);
        release(cx, INSIDE);
        wait(cx, HOLD_DURATION * 2);
        assert_eq!(calls.counts(), (1, 0));
    }

    #[gpui::test]
    fn a_hold_fires_once_and_swallows_only_its_own_click(cx: &mut TestAppContext) {
        let (_host, calls, cx) = open(cx);
        press(cx);
        cx.simulate_mouse_move(
            INSIDE + point(px(1.), px(1.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        wait(cx, HOLD_DURATION * 2);
        assert_eq!(calls.counts(), (0, 1));
        release(cx, INSIDE);
        assert_eq!(calls.counts(), (0, 1));

        press(cx);
        release(cx, INSIDE);
        assert_eq!(calls.counts(), (1, 1));
    }

    #[gpui::test]
    fn leaving_the_emoji_cancels_the_hold(cx: &mut TestAppContext) {
        let (_host, calls, cx) = open(cx);
        press(cx);
        cx.simulate_mouse_move(OUTSIDE, MouseButton::Left, Modifiers::default());
        wait(cx, HOLD_DURATION * 2);
        release(cx, OUTSIDE);
        assert_eq!(calls.counts(), (0, 0));
    }

    #[gpui::test]
    fn removing_the_emoji_cancels_the_hold(cx: &mut TestAppContext) {
        let (host, calls, cx) = open(cx);
        press(cx);
        host.update(cx, |host, cx| {
            host.visible = false;
            cx.notify();
        });
        cx.run_until_parked();
        wait(cx, HOLD_DURATION * 2);
        assert_eq!(calls.counts(), (0, 0));
    }
}
