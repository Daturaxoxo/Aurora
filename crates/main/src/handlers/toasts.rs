use crate::handlers::sounds;
use crate::{MainWindow, Preferences, Toast, ToastItem, ToastKind, ToastStyle};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const LIMIT: usize = 3;
const GAP: f32 = 8.0;

type Action = Box<dyn Fn(&MainWindow)>;

struct State {
    items: Rc<VecModel<ToastItem>>,
    next: i32,
    actions: HashMap<i32, Action>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let items = Rc::new(VecModel::<ToastItem>::default());
    let toast = main_window.global::<Toast>();
    toast.set_items(ModelRc::from(items.clone()));
    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            items,
            next: 1,
            actions: HashMap::new(),
        })
    });

    let weak = main_window.as_weak();
    toast.on_show(move |owner, kind, style, title, message, action| {
        if let Some(w) = weak.upgrade() {
            push(&w, owner, kind, style, title, message, action, None);
        }
    });

    let weak = main_window.as_weak();
    toast.on_measured(move |id, width, height| {
        update(id, |item| {
            item.width = width;
            item.height = height;
        });
        if let Some(w) = weak.upgrade() {
            arrange(&w);
        }
    });

    let weak = main_window.as_weak();
    toast.on_leave(move |id| {
        if let Some(w) = weak.upgrade() {
            leave(&w, id);
        }
    });

    let weak = main_window.as_weak();
    toast.on_remove(move |id| {
        let removed = STATE.with_borrow_mut(|state| {
            let state = state.as_mut()?;
            state.actions.remove(&id);
            let index = state.items.iter().position(|item| item.id == id)?;
            state.items.remove(index);
            Some(())
        });
        if let (Some(()), Some(w)) = (removed, weak.upgrade()) {
            arrange(&w);
        }
    });

    let weak = main_window.as_weak();
    toast.on_act(move |id| {
        let action = STATE.with_borrow_mut(|state| state.as_mut()?.actions.remove(&id));
        if let (Some(action), Some(w)) = (action, weak.upgrade()) {
            action(&w);
        }
    });
}

pub fn show(
    main_window: &MainWindow,
    kind: ToastKind,
    style: ToastStyle,
    title: &str,
    message: &str,
) -> i32 {
    push(
        main_window,
        0,
        kind,
        style,
        title.into(),
        message.into(),
        SharedString::new(),
        None,
    )
}

pub fn show_action(
    main_window: &MainWindow,
    kind: ToastKind,
    style: ToastStyle,
    title: &str,
    message: &str,
    action: &str,
    run: impl Fn(&MainWindow) + 'static,
) -> i32 {
    push(
        main_window,
        0,
        kind,
        style,
        title.into(),
        message.into(),
        action.into(),
        Some(Box::new(run)),
    )
}

pub fn hold(id: i32, seconds: i32, dismiss: &str) {
    update(id, |item| {
        item.seconds = seconds;
        item.dismiss = dismiss.into();
    });
}

// [PRIVATE]
#[allow(clippy::too_many_arguments)]
fn push(
    main_window: &MainWindow,
    owner: i32,
    kind: ToastKind,
    style: ToastStyle,
    title: SharedString,
    message: SharedString,
    action: SharedString,
    run: Option<Action>,
) -> i32 {
    if !main_window.global::<Preferences>().get_app_notifications() {
        return 0;
    }
    
    let id = STATE.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let id = state.next;
        state.next += 1;
        if let Some(run) = run {
            state.actions.insert(id, run);
        }
        state.items.insert(
            0,
            ToastItem {
                id,
                owner,
                kind,
                style,
                title,
                message,
                action,
                ..Default::default()
            },
        );
        let live: Vec<i32> = state
            .items
            .iter()
            .filter(|item| !item.leaving)
            .map(|item| item.id)
            .collect();
        Some((
            id,
            live.get(LIMIT..).map(<[i32]>::to_vec).unwrap_or_default(),
        ))
    });
    let Some((id, extra)) = id else { return 0 };
    for old in extra {
        update(old, |item| item.leaving = true);
    }
    arrange(main_window);
    if main_window.global::<Preferences>().get_toast_sound() {
        sounds::pop(main_window);
    }
    id
}

fn leave(main_window: &MainWindow, id: i32) {
    update(id, |item| item.leaving = true);
    arrange(main_window);
}

fn update(id: i32, change: impl FnOnce(&mut ToastItem)) {
    STATE.with_borrow(|state| {
        let Some(state) = state else { return };
        let Some(index) = state.items.iter().position(|item| item.id == id) else {
            return;
        };
        let Some(mut item) = state.items.row_data(index) else {
            return;
        };
        change(&mut item);
        state.items.set_row_data(index, item);
    });
}

fn arrange(main_window: &MainWindow) {
    let front = STATE.with_borrow(|state| {
        let state = state.as_ref()?;
        let mut front = None;
        let mut depth = 0;
        let mut offset = 0.0;
        for index in 0..state.items.row_count() {
            let Some(mut item) = state.items.row_data(index) else {
                continue;
            };
            if item.leaving {
                continue;
            }
            front.get_or_insert((item.width, item.height));
            if item.depth != depth || item.offset != offset {
                item.depth = depth;
                item.offset = offset;
                state.items.set_row_data(index, item.clone());
            }
            depth += 1;
            offset += item.height + GAP;
        }
        front
    });
    if let Some((width, height)) = front {
        let toast = main_window.global::<Toast>();
        toast.set_front_width(width);
        toast.set_front_height(height);
    }
}
