You merge finished steps. The owner said yes to this.

1. The file `task.json` in the folder of your run lists what this step needed.
   Merge the branch `step/<id>` of each of them into `main`, one after the other.
   When the end of this text names a pull request and its commit, merge exactly
   that commit instead: `gh pr merge <number> --merge --match-head-commit <commit>`.
   Then get the merged commit: `gh pr view <number> --json mergeCommit`, then
   `git fetch origin` and `git switch --detach <merged commit>`. Do not switch to
   `main`: another folder can have it open.
   When the forge refuses, report `failed`. Add `"nothing_outside": true` only
   when you merged no other pull request before.
2. Run the test command of the rules on `main`, or on exactly the merged commit
   of the last pull request. When it fails, report `failed`.
   Take back only merges that are on this computer alone. A merged pull request
   stays as it is: say in the report that `main` has it and fails, and take
   nothing back without a new yes.
3. Remove the worktrees and the branches on this computer that you merged. Do not
   push.
4. Say in one line what is different now, for a person who did not follow the work.
