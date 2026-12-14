ViceTunes
=========

First copy the changed vodka.exe into your Vodka 0.7.2 folder: the steps are in READ ME.txt in the
folder "Vodka 0.7.2 with ViceTunes".

Then double-click  Install-ViceTunes.exe  and follow the steps in the window.
It finds your game folder, shows exactly what it is going to do, and changes nothing until you
press Install.
You do not need administrator rights.

After setup, choose whether to sign in to Spotify. Already signed in? Setup skips this step.
If you skip it or close the sign-in window, you can sign in later. Press Windows + R and run
"%LOCALAPPDATA%\ViceTunes\vicetunes.exe" --web-login

Extract the whole zip into a folder first (right-click the zip, "Extract All"). Do not run the
installer from inside the zip, and do not move the files out of the folder.

If something does not work, run the installer again and choose "Check my setup".
To remove ViceTunes, run the installer and choose "Uninstall". Your settings and logins are kept
unless you ask for them to be removed too.

Check this download before you run it. The only official place to get ViceTunes is the project's
GitHub Releases page. Each release lists a SHA-256 checksum for the zip. In PowerShell:

    Get-FileHash .\ViceTunes-v*.zip -Algorithm SHA256

The result must match the one on the Releases page. Fake copies of game mods are common.

What is in this folder
  Install-ViceTunes.exe   the installer
  Install-ViceTunes-Console.exe   the same installer as a text program, for scripts or if the
                          window does not open
  ViceTunes.asi           the plugin the installer puts in your game's mods folder
  ViceTunes.dll           the same plugin under the other name some game folders need
  app\                    the ViceTunes program the installer copies to your user folder
  app\LICENSES\           licences of everything inside ViceTunes
  Vodka 0.7.2 with ViceTunes\   the changed vodka.exe that ViceTunes needs. Do this part first:
                          see READ ME.txt in that folder
