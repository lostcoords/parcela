# Pull request previews

You can open a trusted worktree today. An unfamiliar pull request needs a different path. Its branch can change the setup command and read anything available to the account that starts it.

**The native pilot can't launch a PR.** A separate Linux build can list private pull requests. The launch flow below has run in isolated tests with synthetic approval. A live, independently approved private PR still needs verification.

## Check a pull request

The review service has its own operating system account. An administrator configures the GitHub App for the intended repository and provisions a private review address. A normal project checkout never receives the signing key.

The stable link opens a review page. Visiting it doesn't run the branch. Signing in identifies the reviewer. The service must still check the repository, author and allowed branch, then match independent approval to the exact commit and base.

A new push changes what you're about to run. Recheck the commit and the approval before continuing.

## Open the app

![The review service checks GitHub approval and starts a disposable VM. The browser uses a fresh app origin on a separate site.](../diagrams/native-review.mmd)

In the isolated test, the reviewer checks the source directory, launch recipe, image and resource limits. One installation has one guest slot. If it's occupied, no job waits in a queue. The reviewer checks again when it becomes available.

**Launch and open** asks for separate consent to run the frontend in this browser. The branch runs in a disposable VM without a network adapter. The service sends only the approved source and reaches the app over a private channel.

The new tab opens at the root of a fresh HTTPS origin. It receives ordinary web responses, including JavaScript. That code runs on the reviewer's computer and can make requests from there. Use a disposable browser profile and test data. Keep real accounts and credentials out of the preview.

## End a review

Closing the app tab leaves the test guest running. From the trusted review page, choose **Stop** or sign out. Losing access or reaching the deadline also closes the route. Browser data already received can remain in the profile.

An unavailable VM, missing approval or interrupted launch leaves execution blocked. There is no fallback to running PR code under a developer's login.

For implementation details, see the [review service](https://github.com/lostcoords/parcela/blob/main/specs/native-review-control.md), [source checks](https://github.com/lostcoords/parcela/blob/main/specs/native-review-source.md) and [VM channel](https://github.com/lostcoords/parcela/blob/main/specs/native-review-channel.md).
