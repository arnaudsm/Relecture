# Relecture for LibreOffice Writer

Local English and French spelling and grammar suggestions from the Relecture desktop app.

## Install

1. In Relecture's settings, choose **Install** next to **LibreOffice** under **Plugins**.
2. Confirm installation in LibreOffice's Extensions dialog. If your system opens the containing folder, open `Relecture.oxt` from that folder or add it in **Tools → Extensions**.
3. Reopen Writer if LibreOffice prompts you to restart. Keep Relecture running and leave **Tools → Automatic Spell Checking** enabled in Writer.
4. Right-click a blue underline and choose a correction. For documents using another default language, set the text language to English or French.

For English and French, the add-on suppresses standard dictionary marks so Relecture can show spelling and grammar suggestions in blue. To restore dictionary checks, turn off **Relecture (hide dictionary underlines)** in **Tools → Options → Languages and Locales → Writing Aids**, or remove the add-on.

## Build

```sh
./libreoffice/package.sh
```
