# Software

A factory for a git repository. You write goals and requests. A planner makes
small steps of them. One agent builds a step, another run reviews it, and
nothing is merged before you say yes.

1. Copy the folder `.canvas` into the top folder of your repository.
2. Write the test command of your project into `.canvas/RULES.md`.
3. Add `/work/` to your `.gitignore`: each step works in a folder of its own there.
4. Approve the file on the Factory page. Then press `/` and write a request, for
   example: "The start page shows the version."

You are asked before each merge. The page shows other finished work under
"Ready for you".
