# kinds

Kind sets: the vocabulary of spaces (organisation, project, task…) and which kind may sit under which.
Filled by stroma-03: `simple.yaml` (minimal set) and `organyzm.yaml` (Organyzm's kinds).
Each kind may ask for encrypted rooms (`encrypted: true`); the tree itself lives in state events,
which are never encrypted, so it works in encrypted rooms too.
