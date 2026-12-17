# Check GitHub review admission

Use a private throwaway repository on GitHub.com and a trusted Parcela checkout.
This interactive check reads the approved commit into memory, verifies the Git
objects and checks the approval again against the **original** SHA. You can
also test how Parcela handles a later dismissal or push. It never
writes to GitHub, checks out files, boots a guest, starts a service or grants
permission to run code.

For a completely local check with a fake GitHub CLI, run
`cargo test --locked --offline --lib proxy::dashboard::pulls::admission::check`.
The live test is ignored unless selected explicitly.

## Prepare a disposable PR

1. Ask a trusted author to open a small, non-draft PR from the same repository
   to its default branch. One plain text file is enough. Keep the base unchanged.
   Parcela considers the 20 most recently updated open PRs, requires fewer than
   100 reviews and applies its [source limits](README.md).
2. A different account with Maintain or Admin access must approve that exact
   head. The approval should be their latest review. Get the numeric repository
   ID, both numeric user IDs, PR number, base branch, base commit and reviewed
   commit from the trusted owner and reviewer independently of PR content.
3. On the **reviewer’s** machine, use a trusted `gh` at `/usr/bin/gh`,
   `/opt/homebrew/bin/gh` or `/usr/local/bin/gh`. Prepare the trusted checkout’s
   Cargo dependencies first. The script uses Cargo offline to run one test.
4. Create a short-lived [fine-grained personal access token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens#creating-a-fine-grained-personal-access-token)
   on the reviewer account for **only this repository**. Grant read access to
   [Pull requests](https://docs.github.com/en/rest/pulls/reviews#list-reviews-for-a-pull-request)
   and [Contents](https://docs.github.com/en/rest/git/trees#get-a-tree) with
   automatic Metadata read access. Verify the grants on GitHub. Parcela checks
   the token format and authenticated identity but cannot verify the full scope
   of its grants.

## Keep the check separate

Create a fresh private directory outside every checkout.

```sh
fixture=$(mktemp -d "$HOME/parcela-github.XXXXXXXX")
fixture=$(cd "$fixture" && pwd -P)
printf '%s\n' "$fixture"
```

Save the token alone in `token` there using a private editor or secret manager.
Never put it in a command, environment variable, chat, project file or log.
In the same directory create `pins.json`, replacing every example value.
Use regular user-owned files with mode 600 or 400 and a directory with mode
700. Keep both files there without symlinks or hard links. The script takes
an absolute path to `pins.json` and reads only the adjacent `token` for access.
It ignores Parcela account settings and existing GitHub CLI logins.

```json
{
  "repository": "acme/shop#123",
  "number": 9,
  "reviewer": 45,
  "author": 765,
  "base": "main",
  "base_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "head": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
}
```

## Verify the approved commit

Run `scripts/check-review-github "$fixture/pins.json" approved` to verify the
current approval and the complete source bundle without changing the PR.
Run from a trusted Parcela checkout as a
regular user at a terminal. Check the displayed repository, PR and SHA before
typing `CHECK`. The check authenticates, verifies the source, verifies admission
again and prints the review ID, file count, tree ID and bundle digest.

## Test a change to the review

Choose one scenario per approval. Both start with the same verification.
**Wait for the second prompt before changing anything.**

- To test dismissal, run `scripts/check-review-github "$fixture/pins.json" dismissed`.
  Have an authorized maintainer dismiss that approval on GitHub while leaving the
  PR open on the same commits. Type `DISMISSED`. The check requires both rejection
  and a [dismissed review](https://docs.github.com/en/rest/pulls/reviews#get-a-review-for-a-pull-request)
  matching the original review ID, reviewer and commit. Revoking the token or
  adding a comment does not count.
- To test a new head, run `scripts/check-review-github "$fixture/pins.json" changed-head`.
  Ask the author to update their disposable branch. A regular push suffices.
  A force push also changes the head when it replaces the commit. Enter the new
  full lowercase commit SHA obtained directly from the author. The check requires
  rejection of the old SHA and a matching new SHA on the same open PR with the
  same author, repository and base. It never downloads the replacement source.

A zero exit and `Verified … on GitHub` confirm the selected transition. A
network failure, missing permission, expired token, unrelated change or
disagreement between API responses fails the check. Verify the current state
on GitHub before retrying. For each new run, restore an eligible PR with a
fresh approval and update the pins. Keep only the non-secret results you need.
Revoke the test token and remove the two private fixture files when finished.

This checks the admission and source APIs. Test [VM isolation and screenshot
delivery](README.md) separately with synthetic inputs.
