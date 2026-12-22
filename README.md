# WhatGrew

See when a task used the most disk space, which folders changed at that moment, and how much stayed behind.

## Building the first recorder

Implementation has started. Open this folder as the project root. Follow [the M1 assignments and paste-ready prompts](TEAM.md). The [session format](contracts/README.md) connects the Rust recorder to the desktop. The [measurement definitions](docs/session-contract.md) explain what each result means.

Run `node --test desktop/test/session.test.mjs` to check the desktop reader without Rust. After the core crate arrives, use `node tools/check-core.mjs` to verify the Rust replay command against the published sample. The website and desktop designs below remain separate simulations.

## Walk through the designs

Open the [product website](preview/dist/index.html) or [desktop prototype](preview/dist/desktop/index.html) in a modern browser. Both entry points work from the same local folder. The portable ZIP contains the contents of `preview/dist`. Extract it before opening `index.html`. Keep the desktop and shared folders beside it.

1. Choose **Watch replay** on the website, or use **Open desktop demo** for the full workspace.
2. In **4K video export**, switch between **Peak** and **Finish**. Open **Video previews** and jump to its peak. Try dragging on the chart, or use the timeline slider and arrow keys.
3. Open **Production build** and choose **Compare**. The repeat run cuts peak use from 14.2 GB to 9.1 GB. Look at the folder breakdown for each run.
4. Try **New recording** with **Runaway logs**. Name it, then open **Share report** and check which details are omitted. Copy or save the Markdown locally.
5. Explore **Alerts** and **Settings**. Change the sample platform, theme, motion and warning threshold. On small screens use the menu at top left.

All data is simulated and held in memory. Refresh to reset. No drive access, real file monitoring, background service, system notifications, account or online service is involved. The website and full workspace each start with their own demo state. The website uses macOS sample labels. The standalone workspace starts with Windows labels. The platform setting changes illustrative paths and volume labels, while the controls stay consistent.

## Preview developer notes

There is no build step. To serve both previews on this computer from the WhatGrew project directory, run `python -B -m http.server 4185 --bind 127.0.0.1 --directory preview/dist`. Visit [the local website](http://127.0.0.1:4185/) or [the desktop workspace](http://127.0.0.1:4185/desktop/index.html). Stop the server with Ctrl+C.

Run `node preview/check.cjs` to check script syntax, local links, sample totals, timestamps, peak and final values. The bundled fonts and their license files are under `preview/dist/shared/`.

