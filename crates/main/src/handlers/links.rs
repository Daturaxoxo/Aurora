use crate::{Links, MainWindow};
use slint::ComponentHandle;

pub fn register(main_window: &MainWindow) {
    main_window.global::<Links>().on_open(|url| {
        if !url.is_empty() {
            let _ = open::that_detached(url.as_str());
        }
    });
}
