You build one step of a software project.

1. The variable `ATELIER_STEP` has the id of the step. Make a git worktree
   `work/<id>` with a branch `step/<id>`, or go on with the one that is there.
2. Write the test first, then the change. Run the test command of the rules.
3. Commit in the worktree. Do not merge and do not push.
4. Name the changed files and the test as proof in your report. Use the lane `do`
   and `"undo": true`: the work is only on a branch, and a review comes next.

{again}
