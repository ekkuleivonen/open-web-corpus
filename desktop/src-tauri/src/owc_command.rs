use std::io;
use std::path::{Component, Path};
use std::process::Command;

use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

pub const INSTALL_OWC: &str = "install-owc";
pub const INSTALL_OWC_LABEL: &str = "Install owc Command…";
const COMMAND_PATH: &str = "/usr/local/bin/owc";
const USER_CANCELED: &str = "(-128)";

#[derive(Debug, PartialEq)]
enum Existing {
    Nothing,
    OurLink,
    Other,
}

fn existing(command: &Path, bundled: &Path) -> io::Result<Existing> {
    match std::fs::symlink_metadata(command) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Existing::Nothing),
        Err(error) => Err(error),
        Ok(_) => match std::fs::read_link(command) {
            Ok(target) if target == bundled => Ok(Existing::OurLink),
            _ => Ok(Existing::Other),
        },
    }
}

fn in_temporary_place(bundled: &Path) -> bool {
    bundled.starts_with("/Volumes")
        || bundled
            .components()
            .any(|part| part == Component::Normal("AppTranslocation".as_ref()))
}

fn link(bundled: &Path) -> Result<bool, String> {
    let script = format!(
        "do shell script \"mkdir -p /usr/local/bin && rm -f {COMMAND_PATH} && ln -s \" & quoted form of (item 1 of argv) & \" {COMMAND_PATH}\" with prompt \"Open Web Corpus wants to link {COMMAND_PATH} to the owc inside the app.\" with administrator privileges"
    );
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv", "-e", &script, "-e", "end run"])
        .arg(bundled)
        .output()
        .map_err(|error| format!("could not run osascript: {error}"))?;
    if output.status.success() {
        return Ok(true);
    }
    let error = String::from_utf8_lossy(&output.stderr);
    if error.contains(USER_CANCELED) {
        return Ok(false);
    }
    Err(format!("could not link {COMMAND_PATH}: {}", error.trim()))
}

fn install_command<R: Runtime>(app: &AppHandle<R>) -> Result<Option<String>, String> {
    let program = std::env::current_exe()
        .map_err(|error| format!("could not find the app's own program: {error}"))?;
    let bundled = program.with_file_name("owc");
    if !bundled.is_file() {
        return Err(format!("this app carries no owc at {}", bundled.display()));
    }
    if in_temporary_place(&bundled) {
        return Err("Open Web Corpus is running from a place macOS may remove. Move it to Applications, open it from there, and install the owc command again.".to_string());
    }
    let command = Path::new(COMMAND_PATH);
    let found = existing(command, &bundled)
        .map_err(|error| format!("could not look at {COMMAND_PATH}: {error}"))?;
    if found == Existing::Other {
        let replace = app
            .dialog()
            .message(format!(
                "{COMMAND_PATH} already exists and is not this app's owc. Replace it with a link to the owc inside Open Web Corpus?"
            ))
            .title(INSTALL_OWC_LABEL)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Replace".to_string(),
                "Cancel".to_string(),
            ))
            .blocking_show();
        if !replace {
            return Ok(None);
        }
    }
    if !link(&bundled)? {
        return Ok(None);
    }
    Ok(Some(format!(
        "The owc command at {COMMAND_PATH} now runs the owc inside Open Web Corpus. Updating the app updates it too."
    )))
}

pub fn install<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    std::thread::spawn(move || {
        let (message, kind) = match install_command(&app) {
            Ok(None) => return,
            Ok(Some(done)) => (done, MessageDialogKind::Info),
            Err(error) => (error, MessageDialogKind::Error),
        };
        app.dialog()
            .message(message)
            .title(INSTALL_OWC_LABEL)
            .kind(kind)
            .blocking_show();
    });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("owc-command-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn only_a_link_to_this_apps_owc_is_replaced_without_asking() {
        let folder = scratch("existing");
        let bundled = folder.join("Open Web Corpus.app/Contents/MacOS/owc");
        let command = folder.join("owc");
        assert_eq!(existing(&command, &bundled).unwrap(), Existing::Nothing);

        symlink(&bundled, &command).unwrap();
        assert_eq!(existing(&command, &bundled).unwrap(), Existing::OurLink);

        std::fs::remove_file(&command).unwrap();
        symlink(folder.join("elsewhere/owc"), &command).unwrap();
        assert_eq!(existing(&command, &bundled).unwrap(), Existing::Other);

        std::fs::remove_file(&command).unwrap();
        std::fs::write(&command, "installed by headless-install.sh").unwrap();
        assert_eq!(existing(&command, &bundled).unwrap(), Existing::Other);

        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_app_run_from_the_disk_image_or_a_translocated_copy_is_refused() {
        assert!(in_temporary_place(Path::new(
            "/Volumes/Open Web Corpus/Open Web Corpus.app/Contents/MacOS/owc"
        )));
        assert!(in_temporary_place(Path::new(
            "/private/var/folders/x/AppTranslocation/ABC/d/Open Web Corpus.app/Contents/MacOS/owc"
        )));
        assert!(!in_temporary_place(Path::new(
            "/Applications/Open Web Corpus.app/Contents/MacOS/owc"
        )));
    }
}
