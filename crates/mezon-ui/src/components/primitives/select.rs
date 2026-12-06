use gpui::{Context, ElementId, EventEmitter, SharedString, Window, prelude::*};

use super::dropdown::Dropdown;

pub enum SelectEvent {
    Change(usize),
}

pub struct Select {
    id: ElementId,
    items: Vec<SharedString>,
    selected: Option<usize>,
    open: bool,
    placeholder: SharedString,
}

impl EventEmitter<SelectEvent> for Select {}

impl Select {
    pub fn new(id: impl Into<ElementId>, items: Vec<SharedString>) -> Self {
        Self {
            id: id.into(),
            items,
            selected: None,
            open: false,
            placeholder: "Select…".into(),
        }
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn value(&self) -> Option<&SharedString> {
        self.selected.and_then(|i| self.items.get(i))
    }

    pub fn set_selected(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.selected = index;
        cx.notify();
    }
}

impl Render for Select {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        Dropdown::new(self.id.clone())
            .items(self.items.clone())
            .selected(self.selected)
            .open(self.open)
            .placeholder(self.placeholder.clone())
            .on_toggle({
                let this = this.clone();
                move |_window, cx| {
                    this.update(cx, |select, cx| {
                        select.open = !select.open;
                        cx.notify();
                    })
                    .ok();
                }
            })
            .on_select({
                let this = this.clone();
                move |index, _window, cx| {
                    this.update(cx, |select, cx| {
                        select.selected = Some(index);
                        select.open = false;
                        cx.emit(SelectEvent::Change(index));
                        cx.notify();
                    })
                    .ok();
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
    };

    use super::{Select, SelectEvent};

    const TRIGGER: Point<Pixels> = point(px(20.), px(10.));
    const OUTSIDE: Point<Pixels> = point(px(400.), px(400.));
    const SECOND_ITEM: Point<Pixels> = point(px(20.), px(90.));

    fn select_window(cx: &mut TestAppContext) -> (Entity<Select>, &mut VisualTestContext) {
        cx.update(|cx| mezon_theme::set_theme(mezon_theme::resolve_theme("dark"), cx));
        cx.add_window_view(|_, _| Select::new("test-select", vec!["One".into(), "Two".into()]))
    }

    fn click(cx: &mut VisualTestContext, position: Point<Pixels>) {
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    fn is_open(select: &Entity<Select>, cx: &mut VisualTestContext) -> bool {
        select.read_with(cx, |select, _| select.open)
    }

    #[gpui::test]
    fn clicking_open_trigger_closes_menu(cx: &mut TestAppContext) {
        let (select, cx) = select_window(cx);
        click(cx, TRIGGER);
        assert!(is_open(&select, cx));
        click(cx, TRIGGER);
        assert!(!is_open(&select, cx));
        click(cx, TRIGGER);
        assert!(is_open(&select, cx));
    }

    #[gpui::test]
    fn clicking_outside_closes_menu(cx: &mut TestAppContext) {
        let (select, cx) = select_window(cx);
        click(cx, TRIGGER);
        click(cx, OUTSIDE);
        assert!(!is_open(&select, cx));
    }

    #[gpui::test]
    fn picking_item_selects_and_closes_menu(cx: &mut TestAppContext) {
        let (select, cx) = select_window(cx);
        let changes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let changes = changes.clone();
            cx.subscribe(&select, move |_, event: &SelectEvent, _| match event {
                SelectEvent::Change(index) => changes.borrow_mut().push(*index),
            })
            .detach();
        });
        click(cx, TRIGGER);
        click(cx, SECOND_ITEM);
        assert!(!is_open(&select, cx));
        assert_eq!(select.read_with(cx, |select, _| select.selected()), Some(1));
        assert_eq!(*changes.borrow(), vec![1]);
    }
}
