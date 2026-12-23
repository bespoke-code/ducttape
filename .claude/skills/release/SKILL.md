---
name: release
description: Publish a new version of ducttape as a GitHub release with packages for every supported system. Reviews the current documentation first, corrects the release process if something changed, then runs a trial build, tags main, checks the draft and publishes it. Use it when the user asks to release, publish, ship or tag a version, or to undo a draft release.
---

# Release

`release.sh` does each step and refuses unsafe ones. `.github/workflows/release.yml`
builds the packages, and the `package-*` recipes in the `justfile` make them. Read
these files for the current systems, tools and options. This skill does not repeat
them, because a copy goes stale.

Run the script from the repository. Without arguments it lists its steps:

```bash
.claude/skills/release/release.sh
```

## 1. Review the documentation

Do this before every release. Do not rely on memory or on an earlier review.
Search online for the current official documentation, read it, and compare it with
the script, the workflow, the recipes and the release notes in the workflow:

- **Release host:** how tags, draft releases and workflow triggers work, and which
  options the command-line tool has.
- **Build machines and actions:** which are deprecated, retired or replaced. Look
  for announced dates too, not only for what fails today.
- **Each system that we package for:** the format, dependencies, signature and
  installation of a package from outside its store or archive.
- **macOS:** what the system does with an app that is not notarized, and the exact
  steps that let a user open it.
- **Supported system versions:** if the release notes and the README still name
  the correct ones.

If all is correct, say so in one line and continue. If something changed:

1. Tell the user what changed, with a link to the page.
2. Correct the script, the workflow, the recipes or the release notes.
3. Test the correction. Send a change of files outside this skill through a pull
   request. Continue after it is on main, because GitHub builds what is on main.

Do not add links, version numbers, dates or names of build machines to this skill.

## 2. Check what main releases

Run `check`. It changes nothing. Correct each blocker before you continue.

If the version is already released, ask the user for the new version. Run `bump`
on a branch and open a pull request. The tag must match the version on main, and
the builds need the lock file to match too.

## 3. Run the trial

Run `trial` in the background; it waits until all packages are built. It creates
no release. If a build fails, correct the cause on main and start again at step 2.

## 4. Tag main

Tell the user the tag, the commit and what is new since the last release. Ask if
you may push the tag. Then run `tag` and `wait`, both in the background: the push
runs the checks of the repository first. Do not skip these checks.

Never start a release from the website of the host. That also creates the tag, so
the workflow tries to make a second release.

## 5. Check the draft

Run `verify`. It downloads the packages and checks the files, checksums and
attestations. Then:

- Compare the sizes with those of the last release. If a package grew clearly
  without a reason, find the cause before you publish.
- Read the release notes of the draft. The installation steps must agree with
  step 1.
- Ask the user to install the package for their system from the folder that
  `verify` prints, and to open the app window. The checks do not open it.

## 6. Publish

Publishing is public. Show the user the link of the draft and ask if you may
publish it. A yes to the tag is not a yes to this. Then run `publish`.

After that, open the release page and make sure that the packages are there and
that the download link in the README leads to them. Delete the downloaded folder.

## If something goes wrong

- **Before publication:** ask the user, then run `undo`. It deletes the draft and
  the tag. Correct the problem on main and start again at step 2.
- **After publication:** never move, delete or use a tag again. People may have the
  packages already. Release a new version with the correction.
