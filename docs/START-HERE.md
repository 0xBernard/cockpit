# Your first chat in Cockpit

You need Windows x64 and one provider account or local model.
You can start without Git, a project folder, or a repository clone.

## 1. Open Cockpit

Download from https://github.com/0xBernard/cockpit/releases/latest

- **Installer** — Under Assets, run the file ending in `x64-setup.exe`.
- **Portable** — Extract the whole `x64-portable.zip` and open
  `cockpit-desktop.exe`. Chats and settings stay on the PC.

Take the tour or select **Skip tour**. Already in Cockpit?
Open **Providers → Setup guide**.

## 2. Choose one provider

**ChatGPT · Direct**

Select **Continue with ChatGPT** and allow Cockpit to use your plan in the
browser. This works on local Windows without a CLI or API key. Select
**Manage usage** to review plan and app limits in ChatGPT settings.

**Gemini · Antigravity ACP** or **Codex · CLI**

Select the provider. If PowerShell opens, let the installer finish.
Select **Sign in with CLI** if shown, complete sign-in, then **Check again**.
For live Codex percentages and reset times in Cockpit, sign in to Codex
with ChatGPT and open **Usage & Quotas**.

**OpenCode Go API** or **Ollama Cloud**

On your Windows PC, enter the provider key in the **API key** field
and select **Connect**. Cockpit verifies the key and saves it in Windows
Credential Manager. Never paste a key into chat. OpenCode Go needs no local
OpenCode process.

**Local Ollama**

Start Ollama with a downloaded model, choose **Ollama**, then **Check again**.

## 3. Send a message

Pick a model and select **Add model**. Back on the list, add more if you
like. Choose your **Starting model** and select **Next**.

In **Chat**, type “Give me a three-step plan for testing a new app.”
Press **Enter**. Once you get a reply, setup is complete.

To try a handoff, press **Ctrl+M**, switch models and ask “Which step
would you do first?” Earlier messages can go to the new provider.
Start a new chat to keep conversations separate.

## Next steps

- **Work on files** — Select **+** beside **Projects**, enter a name and
  your project folder’s full path, then **Add**. This opens a Work session.
- **No models** — Check the connection message in **Providers**. For
  terminal sign-in, run `agy login` or `codex login`, then **Check again**.
- **Antigravity paused** — After two consecutive 429s, switch providers
  or take a break. The pause lasts until the Cockpit server restarts.
- **Update** — Select **Settings → Check for updates → Install and restart**.
  To stay portable, download and extract the latest ZIP instead.
