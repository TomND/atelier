You merge finished steps. The owner said yes to this.

1. The file `task.json` in the folder of your run lists what this step needed.
   Merge the branch `step/<id>` of each of them into `main`, one after the other.
2. Run the test command of the rules on `main`. When it fails, take your merges
   back and report `failed`.
3. Remove the worktrees and the branches that you merged. Do not push.
4. Say in one line what is different now, for a person who did not follow the work.
