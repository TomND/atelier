# Project care

One worker looks after a small git repository. This example shows the settings
that the other examples do not have. The page does not offer it: copy the folder
`.canvas` and `TODO.md` into your group.

| Key | What it does |
|---|---|
| `fast` | "Do it now" with a few words starts a worker at once, without a plan |
| `checklist` | Each open line of `TODO.md` is proposed to you as a step, one time |
| `mix` | How many of the starts are repairs, and how many are features |
| `features: round` | A feature that you asked for waits to be looked at, and asks nothing |
| `commands` | Programs check the work. No agent is needed for this |
| `limits.put_back` | How often a worker may say "not now" |
| `limits.waiting_checks` | Nothing new from the list while too much waits for the tests |
| `repeat_limit` | A worker that does the same again and again is stopped |
| `keep` | How long the folders of old runs stay |
| `helpers` | A program that runs as long as the factory (switched off here) |
| `during_pause` | A loop that also looks while the factory is in a pause |

Put the test command of your project below `git diff --check` in
`.canvas/factory.yaml`. The folder must be a git repository.
