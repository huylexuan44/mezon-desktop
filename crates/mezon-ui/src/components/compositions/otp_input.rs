use crate::components::primitives::{Input, InputEvent, InputState};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Subscription, Window, div,
    prelude::*,
};

use crate::components::OtpCompleteHandler;
use crate::theme::ActiveTheme;

pub struct OtpInput {
    digit_count: usize,
    inputs: Vec<Entity<InputState>>,
    on_complete: Option<OtpCompleteHandler>,
    last_values: Vec<String>,
    pending_self_changes: Vec<usize>,
    _subscriptions: Vec<Subscription>,
}

fn is_otp_separator(c: char) -> bool {
    c.is_whitespace() || c == '-'
}

impl OtpInput {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, digit_count: usize) -> Self {
        let inputs: Vec<Entity<InputState>> = (0..digit_count)
            .map(|_| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .text_align_center()
                        .validate(|text, _cx| {
                            text.chars()
                                .all(|c| c.is_ascii_digit() || is_otp_separator(c))
                        })
                })
            })
            .collect();

        let mut _subscriptions: Vec<Subscription> = inputs
            .iter()
            .enumerate()
            .map(|(i, _)| {
                cx.subscribe_in(&inputs[i], window, {
                    move |this: &mut OtpInput, _, event: &InputEvent, window, cx| {
                        let InputEvent::Change = event else {
                            return;
                        };
                        let raw = this.inputs[i].read(cx).value().to_string();
                        if this.pending_self_changes[i] > 0 {
                            this.pending_self_changes[i] -= 1;
                            if raw == this.last_values[i] {
                                return;
                            }
                        }

                        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                        let separators_only = digits.is_empty()
                            || (digits.len() != raw.len() && digits == this.last_values[i]);

                        if raw.is_empty() {
                            this.set_box_value(i, String::new(), window, cx);
                            if i > 0 {
                                this.inputs[i - 1].update(cx, |input, cx| {
                                    input.focus(window, cx);
                                });
                            }
                        } else if separators_only {
                            let previous = this.last_values[i].clone();
                            this.set_box_value(i, previous, window, cx);
                        } else if digits.len() == 1 {
                            this.set_box_value(i, digits, window, cx);
                            let next = i + 1;
                            if next < this.digit_count {
                                this.inputs[next].update(cx, |input, cx| {
                                    input.focus(window, cx);
                                });
                            }
                            this.emit_complete_if_filled(window, cx);
                        } else {
                            let mut end = i;
                            for (offset, ch) in digits.chars().enumerate() {
                                let idx = i + offset;
                                if idx >= this.digit_count {
                                    break;
                                }
                                this.set_box_value(idx, ch.to_string(), window, cx);
                                end = idx + 1;
                            }
                            if end < this.digit_count {
                                this.inputs[end].update(cx, |input, cx| {
                                    input.focus(window, cx);
                                });
                            }
                            this.emit_complete_if_filled(window, cx);
                        }
                    }
                })
            })
            .collect();
        for (i, input) in inputs.iter().enumerate() {
            let focus_handle = input.focus_handle(cx);
            _subscriptions.push(
                cx.on_focus(&focus_handle, window, move |this, _window, cx| {
                    this.inputs[i].update(cx, |input, cx| input.select_all_content(cx));
                }),
            );
        }

        Self {
            digit_count,
            inputs,
            on_complete: None,
            last_values: vec![String::new(); digit_count],
            pending_self_changes: vec![0; digit_count],
            _subscriptions,
        }
    }

    fn set_box_value(
        &mut self,
        index: usize,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_values[index] = value.clone();
        if self.inputs[index].read(cx).value() == value {
            return;
        }
        self.pending_self_changes[index] += 1;
        self.inputs[index].update(cx, |input, cx| {
            input.set_value(value, window, cx);
        });
    }

    fn emit_complete_if_filled(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.all_filled(cx)
            && let Some(ref cb) = self.on_complete
        {
            let code = self.value(cx);
            cb(code, window, cx);
        }
    }

    fn all_filled(&self, cx: &App) -> bool {
        self.inputs
            .iter()
            .all(|input| !input.read(cx).value().is_empty())
    }

    pub fn on_complete(mut self, handler: OtpCompleteHandler) -> Self {
        self.on_complete = Some(handler);
        self
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for i in 0..self.digit_count {
            self.set_box_value(i, String::new(), window, cx);
        }
        if let Some(first) = self.inputs.first().cloned() {
            window.defer(cx, move |window, cx| {
                first.update(cx, |input, cx| input.focus(window, cx));
            });
        }
    }

    pub fn value(&self, cx: &App) -> String {
        self.inputs
            .iter()
            .map(|input| input.read(cx).value().to_string())
            .collect()
    }

    pub fn field_handles(&self, cx: &App) -> Vec<FocusHandle> {
        self.inputs
            .iter()
            .map(|input| input.focus_handle(cx))
            .collect()
    }
}

impl Render for OtpInput {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = _cx.theme();

        div().flex().flex_row().gap_2().justify_center().children(
            self.inputs.iter().enumerate().map(|(index, input)| {
                let current = input.clone();
                let previous = index.checked_sub(1).map(|prev| self.inputs[prev].clone());
                div()
                    .w(gpui::px(44.0))
                    .bg(theme.bg_primary)
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key != "backspace" {
                            return;
                        }
                        if !current.read(cx).value().is_empty() {
                            return;
                        }
                        if let Some(previous) = &previous {
                            previous.update(cx, |input, cx| input.focus(window, cx));
                        }
                    })
                    .child(Input::new(input))
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{EntityInputHandler, TestAppContext, VisualTestContext};
    use std::sync::{Arc, Mutex};

    fn setup_otp(
        cx: &mut TestAppContext,
        completed: Option<Arc<Mutex<Vec<String>>>>,
    ) -> (Entity<OtpInput>, &mut VisualTestContext) {
        cx.update(|cx| crate::theme::set_theme(crate::theme::Theme::dark(), cx));
        let (otp, cx) = cx.add_window_view(|window, cx| {
            let mut otp = OtpInput::new(window, cx, 6);
            if let Some(completed) = completed {
                otp = otp.on_complete(Arc::new(move |code, _, _| {
                    completed.lock().unwrap().push(code);
                }));
            }
            otp
        });
        cx.update(|window, cx| {
            window.activate_window();
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        (otp, cx)
    }

    fn box_values(otp: &Entity<OtpInput>, cx: &VisualTestContext) -> Vec<String> {
        otp.read_with(cx, |otp, cx| {
            otp.inputs
                .iter()
                .map(|input| input.read(cx).value().to_string())
                .collect()
        })
    }

    fn type_into_focused(otp: &Entity<OtpInput>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let target = otp.read(cx).inputs.iter().find_map(|input| {
                input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                    .then(|| input.clone())
            });
            let target = target.unwrap_or_else(|| otp.read(cx).inputs[0].clone());
            target.update(cx, |input, cx| {
                input.replace_text_in_range(None, text, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.activate_window();
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn typing_digits_one_by_one_fills_sequential_boxes(cx: &mut TestAppContext) {
        let (otp, cx) = setup_otp(cx, None);
        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.update(|window, cx| {
            window.activate_window();
            let _ = window.draw(cx);
        });
        cx.run_until_parked();

        type_into_focused(&otp, "2", cx);
        type_into_focused(&otp, "3", cx);
        type_into_focused(&otp, "7", cx);

        assert_eq!(box_values(&otp, cx), vec!["2", "3", "7", "", "", ""]);
        assert_eq!(otp.read_with(cx, |otp, cx| otp.value(cx)), "237");
    }

    #[gpui::test]
    fn pasting_full_code_into_first_box_fills_once_and_completes_once(cx: &mut TestAppContext) {
        let completed = Arc::new(Mutex::new(Vec::new()));
        let (otp, cx) = setup_otp(cx, Some(completed.clone()));

        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| {
                input.replace_text_in_range(None, "123456", window, cx);
            });
        });
        cx.run_until_parked();

        assert_eq!(box_values(&otp, cx), vec!["1", "2", "3", "4", "5", "6"]);
        assert_eq!(*completed.lock().unwrap(), vec!["123456".to_string()]);
    }

    #[gpui::test]
    fn second_digit_before_focus_moves_goes_to_next_box(cx: &mut TestAppContext) {
        let (otp, cx) = setup_otp(cx, None);

        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.update(|window, cx| {
            window.activate_window();
            let _ = window.draw(cx);
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| {
                input.replace_text_in_range(None, "2", window, cx);
            });
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| {
                input.replace_text_in_range(None, "3", window, cx);
            });
        });
        cx.run_until_parked();

        assert_eq!(box_values(&otp, cx), vec!["2", "3", "", "", "", ""]);
        assert_eq!(otp.read_with(cx, |otp, cx| otp.value(cx)), "23");
    }

    #[gpui::test]
    fn pasting_code_that_starts_with_current_digit_keeps_every_digit(cx: &mut TestAppContext) {
        let completed = Arc::new(Mutex::new(Vec::new()));
        let (otp, cx) = setup_otp(cx, Some(completed.clone()));

        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.update(|window, cx| {
            window.activate_window();
            let _ = window.draw(cx);
        });
        cx.run_until_parked();

        type_into_focused(&otp, "3", cx);

        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.update(|window, cx| {
            window.activate_window();
            let _ = window.draw(cx);
        });
        cx.run_until_parked();

        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| {
                input.replace_text_in_range(None, "345678", window, cx);
            });
        });
        cx.run_until_parked();

        assert_eq!(box_values(&otp, cx), vec!["3", "4", "5", "6", "7", "8"]);
        assert_eq!(*completed.lock().unwrap(), vec!["345678".to_string()]);
    }

    fn focused_box(otp: &Entity<OtpInput>, cx: &mut VisualTestContext) -> Option<usize> {
        cx.update(|window, cx| {
            otp.read(cx)
                .inputs
                .iter()
                .position(|input| input.read(cx).focus_handle(cx).is_focused(window))
        })
    }

    fn focus_box(otp: &Entity<OtpInput>, index: usize, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let target = otp.read(cx).inputs[index].clone();
            target.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.update(|window, cx| {
            window.activate_window();
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn pasting_a_code_with_separators_keeps_only_its_digits(cx: &mut TestAppContext) {
        for pasted in ["123 456", "123-456", "123456 ", " 12 34 56 "] {
            let completed = Arc::new(Mutex::new(Vec::new()));
            let (otp, cx) = setup_otp(cx, Some(completed.clone()));

            cx.update(|window, cx| {
                let first = otp.read(cx).inputs[0].clone();
                first.update(cx, |input, cx| {
                    input.replace_text_in_range(None, pasted, window, cx);
                });
            });
            cx.run_until_parked();

            assert_eq!(
                box_values(&otp, cx),
                vec!["1", "2", "3", "4", "5", "6"],
                "pasted {pasted:?}"
            );
            assert_eq!(*completed.lock().unwrap(), vec!["123456".to_string()]);
        }
    }

    #[gpui::test]
    fn typing_a_separator_changes_nothing(cx: &mut TestAppContext) {
        let completed = Arc::new(Mutex::new(Vec::new()));
        let (otp, cx) = setup_otp(cx, Some(completed.clone()));
        focus_box(&otp, 0, cx);

        type_into_focused(&otp, " ", cx);
        assert_eq!(box_values(&otp, cx), vec!["", "", "", "", "", ""]);
        assert_eq!(focused_box(&otp, cx), Some(0));

        type_into_focused(&otp, "4", cx);
        assert_eq!(focused_box(&otp, cx), Some(1));
        focus_box(&otp, 0, cx);
        cx.update(|window, cx| {
            let first = otp.read(cx).inputs[0].clone();
            first.update(cx, |input, cx| {
                input.replace_text_in_range(Some(1..1), "-", window, cx);
            });
        });
        cx.run_until_parked();

        assert_eq!(box_values(&otp, cx), vec!["4", "", "", "", "", ""]);
        assert_eq!(focused_box(&otp, cx), Some(0));
        assert!(completed.lock().unwrap().is_empty());
    }

    #[gpui::test]
    fn letters_are_still_rejected(cx: &mut TestAppContext) {
        let (otp, cx) = setup_otp(cx, None);
        focus_box(&otp, 0, cx);

        type_into_focused(&otp, "a", cx);
        type_into_focused(&otp, "12a456", cx);

        assert_eq!(box_values(&otp, cx), vec!["", "", "", "", "", ""]);
        assert_eq!(focused_box(&otp, cx), Some(0));
    }
}
