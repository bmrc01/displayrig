use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::os::windows::ffi::OsStrExt;

use anyhow::{Result, ensure};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "DisplayRig";

fn command() -> io::Result<OsString> {
    // Velopack keeps the executable at the same path under `current` across updates.
    let mut command = OsString::from("\"");
    command.push(std::env::current_exe()?);
    command.push("\"");
    Ok(command)
}

fn missing_as_none<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn is_enabled() -> Result<bool> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let Some(key) = missing_as_none(user.open_subkey_with_flags(RUN_KEY, KEY_QUERY_VALUE))? else {
        return Ok(false);
    };
    Ok(missing_as_none(key.get_value::<OsString, _>(VALUE_NAME))? == Some(command()?))
}

pub(crate) fn set_enabled(enabled: bool) -> Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let command = command()?;
        ensure!(
            command.encode_wide().count() <= 260,
            "The DisplayRig executable path is too long for Windows startup."
        );
        let (key, _) = user.create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)?;
        key.set_value(VALUE_NAME, &command)?;
    } else if let Some(key) =
        missing_as_none(user.open_subkey_with_flags(RUN_KEY, KEY_QUERY_VALUE | KEY_SET_VALUE))?
        && missing_as_none(key.get_value::<OsString, _>(VALUE_NAME))? == Some(command()?)
    {
        missing_as_none(key.delete_value(VALUE_NAME))?;
    }
    Ok(())
}
