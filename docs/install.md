# Installing ViceTunes

ViceTunes puts a music app on your in-game phone. You install it once; after that it starts and
stops by itself with the game. You never edit a file, open a terminal or type a path.

## What you need

- Windows 10 or 11 (64-bit).
- Vodka 0.7.2 with the changed `vodka.exe` from the download, in the folder "Vodka 0.7.2 with ViceTunes".
  Its `READ ME.txt` has the steps: keep your own file as `vodka-original.exe`, then copy ours in. The installer
  checks this for you and says so plainly if your Vodka has no phone support.

## Install

1. Download `ViceTunes-v<version>.zip` from the project's GitHub Releases page. That page is the
   only official place. Optional but recommended: check the zip against the SHA-256 shown on the
   same page (`Get-FileHash .\ViceTunes-v0.9.0.zip` in PowerShell).
2. Right-click the zip, **Extract All**, and open the new folder.
3. Double-click **Install-ViceTunes.exe**. A setup window opens. It does not need administrator
   rights.
4. Press **Install**. The window lists the game folders it found, with a note for each saying
   whether it works with ViceTunes. Pick yours, or use **Browse** or drop your game folder on the
   window. If only one folder works with ViceTunes it is already picked.
5. The next page says in plain words what will be added and where. **Show details** lists every
   file and setting. Nothing is changed before you press **Install** there.
6. Sign in to Spotify in the window that opens, or choose **Skip for now** and do it later.
7. When it says "All done", close the game launcher completely if it was open and start it again,
   then start the game the way you always do. The first time, ViceTunes tells you on the phone
   what else, if anything, needs setting up.

The installer refuses to change anything while the game or ViceTunes is running. It says
"Close the game first"; close it and press **Try again**.

You can also drag your game folder onto `Install-ViceTunes.exe`. If an older version is already
installed, the button says **Update** instead of **Install**.

The zip also holds `Install-ViceTunes-Console.exe`, the same installer as a text program. Use it if
the window does not open on your PC (a message then points you to it) or in scripts.

## What it puts where

| What | Where |
| --- | --- |
| The ViceTunes program | `%LOCALAPPDATA%\ViceTunes\` |
| The plugin (`ViceTunes.asi`, or `ViceTunes.dll` for folders that need that name) | the `mods` folder of your game folder |
| Two Windows settings for your account, `LARP_PHONE_SHM=1` and `LARP_PHONE_LAUNCHER=1`, only if your runner supports the phone | your user environment |
| A list of everything it installed, with checksums | `%LOCALAPPDATA%\ViceTunes\install-manifest.json` |

It never replaces or deletes a file it did not install. If a file with the same name is already
there, the installer says so and leaves it. If you already set one of the two Windows settings to a
different value, it leaves yours.

## Update

Download the new zip, extract it, run `Install-ViceTunes.exe` again. It replaces only the files it
installed earlier. Your settings and logins are kept.

## Something is wrong

Run `Install-ViceTunes.exe` and choose **Check my setup**. It checks the program, the plugin, your
runner, the two Windows settings, the phone screen and the log files, and says in plain words what
to fix. If a file is missing or damaged, choose **Repair**. The report contains no passwords and
hides your Windows user name, so you can paste it when asking for help.

- **"Your runner does not support the ViceTunes phone yet."** The runner you picked does not have
  the phone screen feature. ViceTunes is installed, but nothing shows on the phone until the
  runner gets that feature. Use a runner build that has it, or ask its maintainer.
- **The phone has no ViceTunes icon, or nothing appears.** Check that you restarted the game
  launcher after installing (Windows hands new settings only to programs started afterwards). Run
  **Check my setup**.
- **The game starts but ViceTunes does not.** Look at `%LOCALAPPDATA%\ViceTunes\shim.log` (why the
  plugin did or did not start the program) and `app.log` (the program's own messages). Windows
  security software sometimes blocks new programs; allow `vicetunes.exe` if it did.

## Uninstall

Run `Install-ViceTunes.exe` and choose **Uninstall**. It removes exactly the files it recorded and
the two Windows settings it added (a setting you changed afterwards is left alone). Your ViceTunes
data (`%APPDATA%\ViceTunes`: settings; `%LOCALAPPDATA%\ViceTunes\web`: your Spotify login) is kept unless you tell it to remove that too. A
file you edited or added inside the ViceTunes folders is left in place.

## For scripts and support

```
Install-ViceTunes-Console.exe install "D:\Games\vodka" --yes
Install-ViceTunes-Console.exe repair --all --yes
Install-ViceTunes-Console.exe uninstall --remove-data --yes
Install-ViceTunes-Console.exe doctor
Install-ViceTunes-Console.exe list
```

Give `Install-ViceTunes.exe` any command and it does the same job as the console twin, but it is a
window program: PowerShell and cmd do not wait for it unless you use `Start-Process -Wait` or pipe
its output, so scripts should call `Install-ViceTunes-Console.exe`. Run without a command, the
console twin asks its questions in the text window, as the first version did.

`--no-env` skips the two Windows settings. `--help` lists everything. Exit code 0 means success,
1 means something needs attention, 2 means the command line or the download was wrong.

## Why the game folder gets a plugin

The plugin is a tiny file (about 125 KB) that the game loads from its `mods` folder. It does one
thing: when the game starts it starts the ViceTunes program hidden, and when the game ends it stops
it. It shows no windows and cannot take the game down: any problem inside it is written to
`shim.log` and ignored. To switch it off without uninstalling, set the environment variable
`VICETUNES_SHIM_DISABLE=1`.
