# Manual Linux desktop integration

This utility targets the verified Debian 13 Trixie/GNOME 48.7 X11 session. The daemon and
GTK popup are rootless. The package files are provided for installation, but
the development workflow never installs or enables them, edits GNOME settings,
or registers a global shortcut.

## Global keyboard shortcut

`clipboard toggle` opens or closes the native popup. The checked target
session had `Super+Shift+V` unassigned; other GNOME versions, extensions, and
users may differ.

1. Open GNOME Settings → Keyboard → View and Customize Shortcuts → Custom
   Shortcuts.
2. Inspect the current bindings first. If `Super+Shift+V` is in use, choose a
   free key combination instead of replacing another binding.
3. Add a shortcut with command `clipboard toggle` and your chosen key.
4. Verify that a second invocation closes the popup and that Escape closes it
   without restoring a clipboard item.

The application does not write dconf or create this binding automatically.
The setting in `config.toml` is a preference; GNOME shortcut registration is a
separate manual action.

## User service

The unit template is `packaging/systemd/clipboardd.service`. A Debian package
will install it under the systemd user unit directory. After installing a
package, a user may opt into login startup with:

```bash
systemctl --user enable --now clipboardd.service
```

To stop and disable it:

```bash
systemctl --user disable --now clipboardd.service
```

The unit is ordered after `graphical-session.target`, requires an X11 `DISPLAY`,
uses a private runtime directory and `UMask=0077`, and logs to the user journal.
Inspect logs with `journalctl --user -u clipboardd.service`. Never run it with
`sudo`; it must inherit the logged-in user's display environment.

## Data and uninstall

History, settings, and backups are kept in the user's XDG directories. Normal
uninstallation must preserve these files. Purging history and backups is a
separate, confirmed operation; deleting active history does not remove copies
from prior backups. Do not promise forensic erasure on SSDs or modern filesystems.