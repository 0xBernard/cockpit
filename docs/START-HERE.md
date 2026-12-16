# Your first chat in Cockpit

You need Windows x64 and one provider account or local model.
You can start without Git, a project folder, or a repository clone.

## 1. Open Cockpit

Download from https://github.com/miranorthstar/cockpit/releases/latest

- **Installer** — Under Assets, run the file ending in `x64-setup.exe`.
- **Portable** — Extract the whole `x64-portable.zip` and open
  `cockpit-desktop.exe`. Chats and settings stay on the PC.

Take the tour or select **Skip tour**. Already in Cockpit?
Open **Providers → Setup guide**.

## 2. Choose one provider

**Gemini · Antigravity ACP** or **Codex · CLI**

Select the provider. If PowerShell opens, let the installer finish.
Select **Sign in with CLI** if shown, complete sign-in, then **Check again**.
For a ChatGPT account, choose Codex.

**OpenCode Go** or **Ollama Cloud**

Save just the API key in a private text file outside your project.
Enter its full path under **API key file** and select **Save and check**.
Already using an environment variable? Enter its name (`OPENCODE_API_KEY`
or `OLLAMA_API_KEY`) and leave the file field empty. Never paste a key into chat.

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
