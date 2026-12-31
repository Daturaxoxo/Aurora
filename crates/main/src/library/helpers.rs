use jiff::Timestamp;
use jiff::tz::TimeZone;
use slint::{Model, ModelRc, SharedString, VecModel};
use std::time::{Duration, SystemTime};

pub fn update<T: Clone + PartialEq + 'static>(
    items: &ModelRc<T>,
    mut change: impl FnMut(i32, &mut T),
) {
    for i in 0..items.row_count() {
        let Some(before) = items.row_data(i) else {
            continue;
        };
        let mut item = before.clone();
        change(i as i32, &mut item);
        if item != before {
            items.set_row_data(i, item);
        }
    }
}

pub fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

pub fn date(time: i64) -> SharedString {
    match u64::try_from(time) {
        Ok(time) if time > 0 => when(SystemTime::UNIX_EPOCH + Duration::from_secs(time)),
        _ => SharedString::default(),
    }
}

pub fn when(time: SystemTime) -> SharedString {
    Timestamp::try_from(time)
        .map(|time| {
            slint::format!(
                "{}",
                time.to_zoned_datetime(TimeZone::system())
                    .strftime("%-d %b %Y, %H:%M")
            )
        })
        .unwrap_or_default()
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}
