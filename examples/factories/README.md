# Example factories

A factory is a group on the canvas whose agents work without you. The file
`.canvas/factory.yaml` in the folder of the group describes it. These examples
are small on purpose. Copy one and change it.

| Example | What it does | What you get |
|---|---|---|
| [`software`](software) | Builds and reviews what you ask for, and merges after your yes | Changes in a git repository |
| [`todo-bot`](todo-bot) | Does one request after the other, also from a text file | One result for each request |
| [`notes-digest`](notes-digest) | Reads your notes each morning. It needs no git | One short report |
| [`project-care`](project-care) | Looks after a small repository, also from the list `TODO.md` | Small changes that programs have checked. It shows the special settings |

## Start one

1. Copy the folder `.canvas` of the example into the folder of your group. (The
   other files are its README and something to try it with.)
2. Run `atelier factory check FOLDER`. It only reads.
3. Open the Factory space (`Ctrl+4`), select the group, and look at the file.
   The page shows each program that can start. Nothing starts before you
   approve it.

The examples use Claude Code (`program: claude`). For another agent program,
write `copilot` or `opencode`, and a model that it has. Agents cost money or
use your subscription: begin with small limits.
