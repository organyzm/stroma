# oz-stroma-00-essais (throwaway branch, never merged)

Scripts of the three trials of oz-stroma-00 on the Organyzm-on-Stroma bench (bench/oz-stroma.conf), run on the server
as root from /tmp/oz00, the bench lock held by hand; the bench was put back with `bench/run.sh --conf bench/oz-stroma.conf --reset`.

- switch.sh: change the deployed bench in place (sender @organyzm, an existing MAS account as sender, tofu/verified,
  erase the device store).
- h1.py, h1b.py, h1m.py: Stroma as @organyzm on v12 rooms the core account created first (adopt, then origin created).
- h2.py, h2b.py + app/: the Organyzm app's matrix-sdk 0.19.1 built to wasm with a throwaway module (app/oz00.rs, put in
  core/app/rust/src of an Organyzm worktree) driven in headless Chromium (app/driver.mjs, app/page.html): cross-signing
  under MAS, encrypted command room, rule R3 in verified and tofu modes, a second device.
- h3.py, h3b.py: memberships of a role on the root of 200 hydrated nodes with stroma/default.

Report (French): memory/organyzm/spikes/2026-12-08-oz-stroma-00.md in the operator's workspace.
