//! Desktop commands over `soundrobe_lib::commands::dataset`.

use soundrobe_lib::commands::dataset::{dataset_status_at, DatasetStatus};
use soundrobe_lib::state::config::ConfigState;
use std::path::PathBuf;
use tauri::State;

#[tauri::command]
pub fn dataset_status(config: State<'_, ConfigState>) -> DatasetStatus {
    let raw = config.raw();
    let path = raw
        .dataset_path
        .map(PathBuf::from)
        .unwrap_or_else(|| config.data_file("dataset-index.sqlite"));
    dataset_status_at(&path)
}
