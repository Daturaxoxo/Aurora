use super::api::{batch, is_removed, list, listing, number, remote_file};
use super::installer::file_url;
use anyhow::{Context, Result, ensure};
use engine::addons::Addon;
use log::*;
use serde_json::Value;
use shared::downloads;
use std::collections::HashMap;

const FIELDS: &str = "_idRow,_sVersion,_aFiles,_bIsTrashed,_bIsWithheld,_bIsPrivate";

#[derive(Clone, Debug)]
pub struct Latest {
    pub url: String,
    pub file_name: String,
    pub version: String,
    pub variant: String,
    pub hash: String,
    pub size: u64,
}

pub fn latest(addon: &Addon, variant: &str) -> Result<Latest> {
    ensure!(downloads::online(), "online connections are turned off");
    
    if let Some(url) = addon.url(variant) {
        return hosted(addon, variant, url);
    }
    
    let id = addon.mod_id().context("the addon has no download")?;
    batch(&[id], FIELDS, true)
        .context("could not load the addon from GameBanana")?
        .iter()
        .find_map(|record| remote(addon, record))
        .context("the addon has no files on GameBanana")
}

pub fn check(addons: &[(Addon, String)]) -> Result<HashMap<String, Latest>> {
    let mut found = HashMap::new();
    let mut pages = HashMap::new();
    for (addon, variant) in addons {
        if let Some(url) = addon.url(variant) {
            match hosted(addon, variant, url) {
                Ok(latest) => {
                    found.insert(addon.folder.clone(), latest);
                }
                Err(e) => warn!("could not check {} for updates: {e:#}", addon.name),
            }
        } else if let Some(id) = addon.mod_id() {
            pages.insert(id, addon);
        }
    }

    let mut ids: Vec<u32> = pages.keys().copied().collect();
    ids.sort_unstable();
    for record in batch(&ids, FIELDS, false)? {
        if let Some(addon) = pages.get(&number::<u32>(&record, "_idRow"))
            && let Some(latest) = remote(addon, &record)
        {
            found.insert(addon.folder.clone(), latest);
        }
    }
    
    Ok(found)
}

fn hosted(addon: &Addon, variant: &str, url: &str) -> Result<Latest> {
    let name = url.split(['?', '#']).next().unwrap_or(url);
    Ok(Latest {
        url: url.into(),
        file_name: name.rsplit('/').next().unwrap_or(name).into(),
        version: addon.version.clone(),
        variant: variant.into(),
        hash: downloads::get_etag(url)?,
        size: 0,
    })
}

fn remote(addon: &Addon, record: &Value) -> Option<Latest> {
    if is_removed(record) {
        return None;
    }
    
    let file = list(&record["_aFiles"])
        .map(remote_file)
        .filter(|file| !file.archived && file.installable && addon.accepts(&file.name))
        .max_by_key(|file| file.added)?;
    let version = [file.version, listing(record).version, addon.version.clone()]
        .into_iter()
        .find(|version| !version.is_empty())
        .unwrap_or_default();
    Some(Latest {
        url: file_url(file.id),
        file_name: file.name,
        version,
        variant: String::new(),
        hash: file.md5,
        size: file.size,
    })
}
