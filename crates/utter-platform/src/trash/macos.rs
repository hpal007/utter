//! `-[NSFileManager trashItemAtURL:resultingItemURL:error:]`, as Finder's Move to Trash: the item
//! keeps its name and Put Back returns it.

use std::path::Path;

use objc2_foundation::{NSFileManager, NSString, NSURL};

pub(super) fn trash(path: &Path) -> Result<(), String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| error.localizedDescription().to_string())
}
