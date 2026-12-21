use crate::bridge::{Bridge, PopupSpec};
use crate::classes::oneclick::OneClickHandler;
use crate::classes::pages::addons::AddonsHandler;
use crate::classes::pages::lua::LuaScriptsHandler;
use crate::classes::pages::screenshots::ScreenshotHandler;
use crate::classes::pages::settings::SettingsHandler;
use crate::classes::repair::RepairHandler;
use crate::classes::updater::UpdateHandler;
use crate::runtime;
use crate::{CheckboxItem, MainWindow};
use shared::classes::gamebanana::api::game_page;
#[cfg(target_os = "linux")]
use shared::classes::games::launch::EpicFrontend;
use slint::Model as _;
pub struct PopupHandler;

impl PopupHandler {
    pub fn setup(window: &slint::Weak<MainWindow>) {
        let w = window.clone();
        window.unwrap().on_popup_confirm_callback(move |id| {
            if let Some(ww) = w.upgrade() {
                match id.as_str() {
                    "discord-popup" => {
                        let _ = open::that("https://discord.gg/565jfeYsbp");
                    }
                    "gamebanana-popup" => {
                        let page = runtime::get()
                            .ok()
                            .and_then(|r| game_page(&r.snapshot().game.descriptor().id));
                        match page {
                            Some(page) => {
                                let _ = open::that(page);
                            }
                            None => log::warn!("the selected game has no GameBanana page"),
                        }
                    }
                    "screenshot-delete" => {
                        ScreenshotHandler::confirm_delete(&w);
                    }
                    "addon-delete" => {
                        AddonsHandler::confirm_delete(&w);
                    }
                    "update-popup" => {
                        UpdateHandler::start_update(&w);
                    }
                    "lua-delete" => {
                        LuaScriptsHandler::confirm_delete(&w);
                    }
                    "beta-phase-inactive" => {
                        log::info!("continuing on a version whose beta phase has ended");
                    }
                    crate::classes::pages::settings::IGNORE_CHECKSUM_POPUP_ID => {
                        SettingsHandler::confirm_ignore_checksum();
                    }
                    crate::classes::pages::settings::START_METHOD_POPUP_ID => {
                        SettingsHandler::confirm_start_method(&ww);
                    }
                    crate::classes::launcherpick::POPUP_ID => {
                        crate::classes::launcherpick::browse(&w);
                    }
                    #[cfg(target_os = "linux")]
                    crate::classes::heroicpick::POPUP_ID => {
                        crate::classes::heroicpick::choose(&w, EpicFrontend::Heroic);
                    }
                    crate::classes::gamesnote::POPUP_ID => {
                        crate::classes::gamesnote::dismiss();
                    }
                    #[cfg(target_os = "linux")]
                    crate::classes::desktop::POPUP_ID => {
                        crate::classes::desktop::apply(true);
                        crate::classes::desktop::mark_prompted();
                        ww.set_desktop_entry(true);
                    }
                    "repair" => {
                        let checkboxes = ww
                            .get_popup_checkboxes()
                            .iter()
                            .collect::<Vec<CheckboxItem>>();
                        let validate_files = checkboxes[0].checked;
                        let clean_cache = checkboxes[1].checked;
                        let remove_files = checkboxes[2].checked;

                        match RepairHandler::repair(validate_files, clean_cache, remove_files) {
                            Ok(report) => {
                                Bridge::show_popup_spec(
                                    &w,
                                    PopupSpec {
                                        id: "repair-summary".to_owned(),
                                        title: "Repair finished".to_owned(),
                                        message: report.summary(),
                                        kind: if report.warnings.is_empty() {
                                            "info"
                                        } else {
                                            "warning"
                                        }
                                        .to_owned(),
                                        ..PopupSpec::default()
                                    },
                                );
                            }
                            Err(e) => {
                                Bridge::show_toast(&w, &e.to_string(), "error");
                            }
                        }
                    }
                    crate::classes::oneclick::POPUP_ID => {
                        OneClickHandler::confirm(&w);
                    }
                    crate::classes::oneclick::SWITCH_POPUP_ID => {
                        OneClickHandler::confirm_switch(&w);
                    }
                    _ => {}
                }
            }
        });

        let w = window.clone();
        window.unwrap().on_popup_cancel_callback(move |id| {
            if let Some(_w) = w.upgrade() {
                if id.as_str() == "beta-phase-inactive" {
                    std::process::exit(0);
                }

                if id.as_str() == "screenshot-delete" {
                    ScreenshotHandler::cancel_delete();
                }

                if id.as_str() == crate::classes::pages::settings::IGNORE_CHECKSUM_POPUP_ID {
                    SettingsHandler::cancel_ignore_checksum(&w);
                }

                if id.as_str() == crate::classes::pages::settings::START_METHOD_POPUP_ID {
                    SettingsHandler::cancel_start_method(&w);
                }

                if id.as_str() == crate::classes::oneclick::POPUP_ID
                    || id.as_str() == crate::classes::oneclick::SWITCH_POPUP_ID
                {
                    OneClickHandler::cancel();
                }

                if id.as_str() == crate::classes::gamesnote::POPUP_ID {
                    crate::classes::gamesnote::dismiss();
                }

                #[cfg(target_os = "linux")]
                if id.as_str() == crate::classes::heroicpick::POPUP_ID {
                    crate::classes::heroicpick::cancel();
                }

                #[cfg(target_os = "linux")]
                if id.as_str() == crate::classes::desktop::POPUP_ID {
                    crate::classes::desktop::mark_prompted();
                }
            }
        });

        #[cfg(target_os = "linux")]
        let w = window.clone();
        #[cfg(target_os = "linux")]
        window.unwrap().on_popup_alt_callback(move |id| {
            if id.as_str() == crate::classes::heroicpick::POPUP_ID {
                crate::classes::heroicpick::choose(&w, EpicFrontend::Epic);
            }
        });
    }
}
