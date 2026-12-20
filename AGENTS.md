# Guidelines

- Prefer standard libraries.
- Do not go overboard with crates.
- The software must be supported on Linux and Mac (x86-64 and ARM architectures). Desktop app, no cloud deployments.
- Avoid comment bloat.
- Performance is key. Optimize for speed and low memory usage while keeping the app responsive. Utilize multi-threading and parallelism wherever possible.
- Use conventional commits. Full commit messages explain WHY something was done and use up to 10 bullet points to explain what was done.
- No upstream CI/CD pipeline configurations. Locally, define pipelines in a file and prefer using "just" to run parts or the full pipelines.
- ASD-STE100 for technical texts.
- Name code in the terms of film digitization and panorama stitching (roll, frame, scan, preview, panorama, canvas, corners, crop, film base). Do not use generic graphics or systems jargon such as `quad` when a domain word exists.
- DO NOT modify top-level Markdown files without prior approval.
- The README.md on the top level must always be kept short, up to date and start with the WHY of the product, followed by an example input and output photos, and then installation instructions.
- TODOs and work items for later go to `docs/draft/TODOs.md`.
