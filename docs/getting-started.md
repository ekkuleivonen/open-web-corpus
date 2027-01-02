# Getting started

Start in [solo mode](glossary.md) on macOS, Linux or Windows, collect a few pages and query them. Solo mode is your local starting point—when you’re ready to share a collection, you can create a network or join one with an invitation and bring your saved pages along.

Choose either the **desktop app** (recommended) or the **headless command line**.

## Option 1: Desktop app

### 1. Install and open

On macOS or Linux (x86-64 or ARM64; Linux needs glibc 2.35 or newer, as in Ubuntu 22.04 or Debian 12), run:

```sh
curl -fsSL https://openwebcorpus.org/desktop-install.sh | sh
```

This installs the desktop app, links `owc` into `~/.local/bin` (adding it to your `PATH` if needed) and downloads the headless browser OWC uses to render JavaScript pages.

On **Windows 10/11 (x86-64)**, download and run `Open-Web-Corpus-Setup.exe` from [GitHub Releases](https://github.com/ekkuleivonen/open-web-corpus/releases/latest). It installs per user into `%LOCALAPPDATA%\Open Web Corpus` with no Administrator prompt and adds `owc.exe` to your user `PATH` (open a new PowerShell window to pick up `owc`).

Open **Open Web Corpus**. On first launch, the app starts a local peer in solo mode in `~/.local/share/owc` (or `%LOCALAPPDATA%\owc` on Windows) automatically—no network setup needed. Once the peer’s browser check finishes, the app opens straight into your workspace (if it shows a lock screen—for example, Ubuntu 24.04 blocking the browser sandbox—follow the fix shown on screen, or see [the browser and a complete peer](running-a-peer.md#the-browser-and-a-complete-peer)).

### 2. Collect a few pages

Choose a public site you have permission to crawl (OWC does not check `robots.txt`). A good practice site is `https://books.toscrape.com/`:

1. Open **Crawls → New crawl** (`Ctrl+N` or `Cmd+N`).
2. Enter `https://books.toscrape.com/` in **Start at**.
3. Choose **All of books.toscrape.com** (`books.toscrape.com/*`).
4. Set **Capture limit** to `10` and choose **Request crawl**.

**Crawls** opens and shows **Collected** and **Ready to query** rising as pages are fetched and indexed.

### 3. Explore your pages

Each **Research** in the desktop app gives you three views over your corpus:

- **Browse** (`Ctrl+1` or `Cmd+1`): paste `books.toscrape.com` or type a search word in the omnibox to read captured pages offline, step through capture timelines, inspect **Links** and parsed **Rows**, or highlight a book’s title and price in **Content** and choose **Make into a view**.
- **SQL** (`Ctrl+2` or `Cmd+2`): run read-only SQL across every captured page. Try:

```sql
SELECT site, host, pages, captures FROM hosts;
```

```sql
SELECT p.url, d.text AS title
FROM dom d
JOIN pages p USING (capture_id)
WHERE d.name = 'title'
LIMIT 10;
```

- **Agent** (`Ctrl+3` or `Cmd+3`): if you have Claude Code, Codex, Antigravity or Pi installed and signed in, switch to **Agent** and ask a question about the books you captured. Every SQL query it runs is visible, and any new crawl asks for your approval first.

---

## Option 2: Headless CLI

> If you already installed and opened the desktop app above, you already have `owc` on your `PATH` and a running solo peer—check `owc status` and skip straight to **step 3**. (Do not run `headless-install.sh` while the desktop app is installed; uninstall the desktop app first if you want the headless binary only.)

### 1. Install `owc`

On macOS or Linux (x86-64 or ARM64; Linux needs glibc 2.35 or newer):

```sh
curl -fsSL https://openwebcorpus.org/headless-install.sh | sh
```

On Windows 10/11 (x86-64), download `owc-x86_64-pc-windows-msvc.zip` from [GitHub Releases](https://github.com/ekkuleivonen/open-web-corpus/releases/latest) and extract `owc.exe` into a folder on your `PATH`.

Open a new terminal or PowerShell window (or run the `PATH` line the installer prints), then check:

```sh
owc --version
```

To build from source instead, see [Contributing](../CONTRIBUTING.md#your-first-contribution).

### 2. Start a peer in solo mode

```sh
owc network create --solo
owc status
```

Wait until `owc status` shows `Status: running` and `Complete: yes`. `Complete: yes` means the peer’s browser has rendered a page and is ready to crawl and answer SQL.

### 3. Capture a few pages

Choose a public site you have permission to crawl (the current crawler does not check `robots.txt`). Quote patterns so your shell leaves `*` alone:

```sh
owc crawl 'https://books.toscrape.com/*' --limit 10
```

The [pattern](glossary.md#crawling) `https://books.toscrape.com/*` follows matching links on that host up to the page limit. Use `owc crawl list` to check how many captures are collected and ready to query.

OWC renders public JavaScript pages in its headless browser and archives complete responses, but never logs in, pays for access or bypasses bot challenges. Requests to localhost or private network addresses are refused.

### 4. Query your captures

Search or open captured pages from the terminal:

```sh
owc query 'site:books.toscrape.com'
```

Or run read-only SQL:

```sh
owc sql "SELECT site, host, pages, captures FROM hosts"
owc sql "SELECT url, http_status, flags FROM captures LIMIT 10"
```

`captures` includes every fetch attempt (including redirects, failures and flagged pages). `pages` selects the latest unflagged capture of each URL, excluding redirects.

Parsed tables (`dom`, `json`, `csv`) are built in the background; if a query returns no rows immediately after a crawl, wait a few seconds and run it again:

```sh
owc sql "SELECT p.url, d.text FROM dom d JOIN pages p USING (capture_id) WHERE d.name = 'title' LIMIT 10"
owc sql "SHOW TABLES"
```

See the [SQL reference](schema.md) for all tables, CSS selectors (`css(...)`), full-text `search(...)`, saved views and query limits.

### 5. Stop and resume

```sh
owc peer stop
```

Stopping keeps your captures and keys. Run `owc peer start` to resume later.

A peer in the default folder (`~/.local/share/owc` on macOS and Linux, `%LOCALAPPDATA%\owc` on Windows) registers [automatic startup](running-a-peer.md#automatic-startup-after-a-reboot) so it starts after a reboot or sign-in, while `owc peer stop` keeps it stopped until you start it again.

---

## Next steps: share a network

Solo mode lets you start without networking, and moves cleanly into a shared network whenever you’re ready:

- **Join an existing network:** if someone has sent you an invitation, choose **Join a network** in the desktop status bar or run `owc join`. [Your saved pages and views come along](running-a-peer.md#move-to-another-network).
- **Start a network and invite someone:** in the desktop app, open **Network → Invite someone → Copy invitation** (choose the network’s name there first). From the CLI, promote your solo peer in place and create an invitation:
  ```sh
  owc network create --name 'My network'
  owc fleet backup my-fleet.key
  owc network invite
  ```
  Keep `my-fleet.key` safe on another device—anyone with the fleet secret can act as your fleet and OWC cannot recover it. Send the network invitation only to people you trust.
- **Add another computer of your own:** choose **Add a computer…** in the desktop bottom-right menu, or run `owc fleet add user@computer`. See [Add my computer](running-a-peer.md#add-my-computer) for Macs and computers without SSH.
- **Connect an external AI client:** run `owc mcp` to expose your peer to Claude Code, Codex or any stdio MCP client. See [Ask with an AI harness](running-a-peer.md#ask-with-an-ai-harness).

Check `owc status` on both computers after connecting: the network ID should match, peer IDs should differ and only your own computers should share a fleet ID. See [Running a peer](running-a-peer.md) for how peers share crawls, rank jobs, protect evidence and manage contributions.

## Run an isolated trial

If you already run a peer in the default folder and want a disposable sandbox without touching it, pass `--data` on every command:

```sh
owc_data=$(mktemp -d /tmp/owc-trial-XXXXXX)
owc --data "$owc_data" network create --solo
owc --data "$owc_data" status
owc --data "$owc_data" crawl 'https://books.toscrape.com/*' --limit 10
owc --data "$owc_data" sql "SELECT site, host, pages, captures FROM hosts"
owc --data "$owc_data" peer stop
```

On Windows PowerShell, pass `--data "$env:TEMP\owc-trial"` on each command instead.

Each `--data` folder downloads its own browser (~130 MB) on first start and never installs a boot service. Once stopped, you can delete the trial folder to remove the trial completely.
