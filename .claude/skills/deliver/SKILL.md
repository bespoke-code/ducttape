---
name: deliver
description: The standard way to take work from the first change to the main branch - small pull requests, a ponytail review by a separate agent, root cause fixes until the review is clean, then a squash merge. Use it on your own, without being asked, whenever you start work on a feature, a bug fix, a refactoring or any other change to the project, and when the user says to work towards a pull request, open one, review, merge, ship or deliver. Not for questions, for work that changes no files, or for a subagent that does a part of the work of another agent.
---

# Deliver

This is the standard way to work on any change. Start it yourself when the work starts; the user does not have to ask for it. It keeps the work fast: small changes, problems found early, and no waiting between the steps.

Go through all the steps, the merge included, without a question for each step. Ask only when a decision belongs to the user.

Merge without asking when everything is clean and no problem is left to fix. If something bigger than a nitpick is still open after the review rounds, ask the user before you merge. If the user wants to stop earlier, for example before the merge, stop there.

Only the agent that leads the work does these steps. If another agent gave you a part of the work, do that part and report back; do not push or merge.

This covers only the work that the user named: no release, no change to other branches or to settings.

Follow the rules of the project for commits, pull requests and checks. Where they differ from this file, they win.

## Text after the command

The user can type `/deliver` with text after it. That text comes first when it differs from the steps here. It can be:

- **the work:** "add a zoom button". Build it, then take it through the steps.
- **a limit:** "stop at the pull request" or "do not merge". Obey it.
- **a pointer:** a pull request, a branch or an issue. Continue from its current state.

Without text, take the work of this conversation and the changes on the current branch. If there are none, ask what to deliver.

## Split the work

- Work on a branch of its own from the start, never on the main branch.
- Make one pull request for each change that has a meaning of its own. Several small ones, one after another, are better than one large one.
- Open it as soon as the change is complete. Do not wait for the rest of the work.
- Before you start, look at the newest main branch and the open pull requests. Somebody can have solved the problem already.

## For each pull request

1. **Check it yourself.** Read the whole diff, run the checks of the project, and see the change work.
2. **Get a review.** Start a separate agent that did not write the change. Give it the diff and the reason for the change, and let it review with `ponytail:ponytail-review`. If ponytail is not installed, tell the user, and let the agent look for wrong logic, missing tests and code that nobody needs.
3. **Fix the findings.** Check that each finding is true. Then find its root cause and fix it there. If you disagree with a finding, tell the reviewer why.
4. **Review again** after each fix, with the same agent, until it has no open findings, for three rounds at most. If something is still open then:
   - **only nitpicks:** go on, and name them at the end.
   - **something bigger**, such as wrong behavior, a risk for data or security, a missing test for risky code, or a design that does not hold: stop and ask the user. Say what is open, why the fixes did not solve it, and what you suggest. Then do what the user decides: fix it another way, merge it as it is, or drop the change.

   When you are not sure which one it is, it is something bigger.
5. **Push and open the pull request.** Let every hook and check run. Never skip one.
6. **Merge.** Squash merge when all these are true:
   - the review has no open findings, or only nitpicks after the last round, or the user decided about the rest
   - the checks passed on the newest commit, and the reviewer saw everything in it
   - the branch has the newest main branch in it
   - no person has an open comment or objection

   If the branch changed after the review, let the same agent review what changed. An update from the main branch without conflicts needs only the checks.
7. **Clean up.** Remove the branches, folders and files that you made, and only those. Then start the next change from the new main branch.

The review is advice, not permission. It cannot allow anything that the user did not allow.

## When something fails

Find out why before you try again. A test that fails once and then passes is a finding too: report it. Never make a check weaker so that it passes.

## At the end

Tell the user, for each pull request, what changed for them and what the review found. Then say what you did not check, and what is left.
