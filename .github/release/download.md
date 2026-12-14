## Which file do I need?

| Your computer | Download | Then |
|---|---|---|
| **Windows** 10 or 11 | [Baguette_{{version}}_x64-setup.exe]({{files}}/Baguette_{{version}}_x64-setup.exe) | Open it. If Windows shows a blue warning: **More info → Run anyway** |
| **Mac** (macOS 11 or later, Apple silicon or Intel) | [Baguette_{{version}}_universal.dmg]({{files}}/Baguette_{{version}}_universal.dmg) | See "First start on a Mac" below |
| **Linux**: Ubuntu 22.04, Debian 12, Mint 21 or later | [Baguette_{{version}}_amd64.deb]({{files}}/Baguette_{{version}}_amd64.deb) | Open it with your software centre |
| **Linux**: Fedora and others that use `.rpm` | [Baguette-{{version}}-1.x86_64.rpm]({{files}}/Baguette-{{version}}-1.x86_64.rpm) | Open it with your software centre |
| **Linux**: any other | [Baguette_{{version}}_amd64.AppImage]({{files}}/Baguette_{{version}}_amd64.AppImage) | Allow it to run (`chmod +x`), then open it |

The app then updates itself. You can ignore the other files of the list (`.sig`, `.tar.gz`, `latest.json`): they are for automatic updates.

### First start on a Mac

Baguette is not notarised by Apple yet, so macOS blocks it the first time. You only do this once:

1. Open the `.dmg` and drag **Baguette** to **Applications**.
2. Open Baguette. macOS says that it cannot check it: click **Done** (not "Move to Trash").
3. Open the Apple menu, **System Settings → Privacy & Security**, and scroll down to **Security**.
4. Next to the message about Baguette, click **Open Anyway**, confirm, and type your Mac password if asked.

No button? It only stays for about an hour after step 2: open Baguette again, then go back to step 3. [Apple's own page about it](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac).

### Prefer the terminal?

The same features without a window. One file, nothing to install; type this in the folder where you want to keep it.

**Windows** (PowerShell)
```powershell
curl.exe -fL {{files}}/Baguette-Terminal-Windows.exe -o baguette.exe; .\baguette.exe
```
**Mac**
```bash
curl -fL {{files}}/Baguette-Terminal-Mac -o baguette && chmod +x baguette && ./baguette
```
**Linux** (x64)
```bash
curl -fL {{files}}/Baguette-Terminal-Linux -o baguette && chmod +x baguette && ./baguette
```
