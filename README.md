<img src="assets/displayrig.png" width="64" height="64" alt="">

# DisplayRig

DisplayRig helps you adjust monitor brightness and switch between display arrangements on Windows. Save a layout for your desk, another for a TV or projector, and switch between them from the system tray.

![DisplayRig showing display profiles, tray brightness controls, and keyboard shortcuts](assets/displayrig-screens.png)

## Install and open

Download the latest Windows x64 setup executable from the [releases page](https://github.com/bmrc01/displayrig/releases) and run it. Installed copies check for stable updates in the background. Open **Settings** and look under **About** for the installed version, update actions, and download progress. Select **Restart to update** when the download finishes, or let DisplayRig apply it the next time you launch the app. The installer is unsigned, so Windows may show a warning before it runs.

Once DisplayRig is running, click its icon in the system tray to open the brightness controls. If you don't see the icon, look in the hidden icons area. Select **Display settings** in the popover, or right-click the tray icon and select **Open**. The tray menu also contains **Profiles** and **Quit**.

Select the gear at the bottom of the navigation pane to open **Settings**. In a narrow window, open the pane from the title bar first. Turn on **Start with Windows** to launch DisplayRig in the tray when you sign in to your Windows account. The setting is off by default. Settings also shows the installed version.

## Adjust brightness

Drag a display's brightness slider or scroll over it in the tray popover or Display settings. When the slider has keyboard focus, use the arrow keys for smaller steps.

Brightness controls appear for supported active displays. Built-in screens need Windows brightness support. For an external monitor, enable DDC/CI in the monitor's own menu and use a compatible connection. Some monitors or connections may not support brightness control.

Use **App theme** in Settings to choose **Light**, **Dark**, or **Use system setting**. The last option follows the Windows app theme.

## Save and switch display profiles

Profiles remember which displays are enabled, their arrangement, and settings such as orientation, resolution, Windows scaling, refresh rate, and the main display.

1. Open Display settings from the tray and select **New profile**. The editor starts with your current Windows display arrangement.
2. Drag displays into position. Select a display to change its settings or make it the main display. Use **Enable** and **Disable** to choose which displays the profile uses.
3. Name and **Save** the profile. Saving does not apply the layout.
4. In Display settings, select **Apply** beside the profile. You can also choose it from the tray icon's **Profiles** menu.
5. Select **Keep changes** within 15 seconds. Otherwise, DisplayRig restores the previous arrangement. Select **Revert** to restore it immediately.

Use **Edit** to change a saved profile. A profile marked **In use** matches the current Windows display settings. **Custom layout in use** means no saved profile matches. DisplayRig refreshes when Windows reports a display change, and you can also select **Refresh**.

Each profile must have at least one enabled display, and every display enabled in the profile must be connected when you apply it. Profiles are saved for your Windows user account in `%LOCALAPPDATA%\DisplayRig\profiles.json`.

## Use shortcuts

Open **Shortcuts** from the main navigation to change global shortcuts. Select the current keys or **Assign shortcut**, press a combination, and select **Save**. **Reset** restores the default and **Clear** removes the shortcut. Global shortcuts work whenever DisplayRig is running in the tray.

| Default | Action |
| --- | --- |
| Ctrl+Alt+Shift+↓ | Decrease brightness |
| Ctrl+Alt+Shift+↑ | Increase brightness |
| Ctrl+Alt+Shift+P | Open the profile picker |

Hold a brightness shortcut to repeat it. Each supported active display changes from its current level by the configured **Brightness step**, which defaults to 5 percentage points. For the profile picker, hold the shortcut's modifiers and press its last key repeatedly to cycle. Release a modifier to apply the selected profile, or press Esc to cancel. In the confirmation popup, press Enter to keep the layout or Esc to restore the previous layout. DisplayRig reverts after 15 seconds if you leave it unconfirmed.

To apply a profile immediately with a shortcut, open **New profile** or **Edit** in Display settings. Set **Shortcut to apply**, then save the profile. The assigned keys appear next to the profile and on the **Shortcuts** page, where **Edit profile** takes you back to the editor. Each shortcut uses Windows, Ctrl, Alt, or Shift with another key. DisplayRig shows a conflict if another action already uses the combination or Windows cannot register it.

## Build from source

Install [Rust with rustup](https://rustup.rs/) and the MSVC C++ build tools with a Windows SDK. From a Windows terminal in the repository, run:

```powershell
cargo build --release --locked
.\target\release\displayrig.exe
```

## Development

GPUI's experimental hot-reload integration can be enabled for development with the Dioxus CLI:

```powershell
rustup toolchain install nightly
cargo install dioxus-cli --version '=0.7.10' --locked
dx serve --platform windows --hot-patch --features hot-reload --locked
```

**Known issue:** This command currently fails on this Windows setup with `Missing rustc capture`, so hot reloading is not yet working here. This appears related to [Dioxus's Windows argument-file issue](https://github.com/DioxusLabs/dioxus/issues/5813). When supported, changes to GPUI view rendering can be patched into the running app while preserving its state; some changes require a restart. Quit any other DisplayRig instance before starting the development app.

Install the repository's Git hooks:

```powershell
cargo install --locked prek cocogitto
prek install
```

The pre-commit hook checks formatting when Rust files are staged. Run `cargo fmt` and stage the changes if it reports a problem. The commit-message hook requires [Conventional Commits](https://www.conventionalcommits.org/), for example `fix(tray): refresh brightness after wake`.

Run the Windows CI checks with:

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```
