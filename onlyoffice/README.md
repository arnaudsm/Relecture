# Relecture for ONLYOFFICE

Local English and French spelling and grammar suggestions with Relecture-V1-2B and reasoning disabled.

## Install on Linux

1. Update and launch the Relecture desktop app (Flatpak version 0.2.2 or newer). Leave it running while proofreading.
2. Install **AI Tools** from the ONLYOFFICE Desktop Editors 10 home screen. Choose **Accept & Install** and restart ONLYOFFICE. If the tab is hidden, open **Settings**, turn on **Enable AI features**, and click **Apply**. See the [ONLYOFFICE installation guide](https://helpcenter.onlyoffice.com/desktop/desktop-using-ai/desktop-setting-ai#installing-the-add-on).
3. In Relecture's settings, choose **Install** next to **OnlyOffice** under **Plugins**. Relecture opens the installation guide and saves `Relecture.plugin` in Downloads. In an ONLYOFFICE document, open **Plugins → Plugin Manager → Install plugin manually** and select the saved file. Update or replace the previous plugin if it is already installed.
4. Enable **Relecture** under **Plugins → Background plugins**. Click a blue underline in the document and choose a suggestion to apply it.

Relecture uses the editor's text annotations API and checks the text locally. Each review is limited to 500 characters.

## Build

```sh
./onlyoffice/package.sh
```
