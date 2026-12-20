# Run two copies of a site

Edit a page in one folder and leave the other open in a second tab. Each folder gets its own HTTPS address. You need the native build, an enrolled login and Python 3 on the service's [PATH](/docs/configuration#how-parcela-finds-tools).

## Make a small site

Use a new directory so the web server only sees the file you create. Run the commands in the same terminal.

```sh
demo=$(mktemp -d)
mkdir -p "$demo/hello/public"
cd "$demo/hello"
printf '%s\n' '<h1>First copy</h1>' > public/index.html
```

Save this as `parcela.yaml` next to the `public` directory. The server only serves files under `public`. Keep secrets and symlinks out of that directory.

```yaml
version: 1
project: hello
services:
  web:
    command: python3 -m http.server "$PORT" --bind 127.0.0.1 --directory public
    http:
      healthcheck: /
```

## Open the first copy

```sh
parcela init
parcela up
```

The first command shows the server command and health check. The second starts Python. Open the printed HTTPS address on this machine. You should see **First copy**. If the browser warns about the certificate, [check the CA](/docs/getting-started#open-the-https-address).

## Change the second copy

```sh
mkdir -p "$demo/second/public"
cp parcela.yaml "$demo/second/"
cd "$demo/second"
printf '%s\n' '<h1>Second copy</h1>' > public/index.html
parcela up
```

Open the new address in a second tab. The first tab still shows **First copy** after you refresh it.

Run `parcela ui` and choose `hello` under **Projects**. Use the paths ending in `/hello` and `/second` to match each server to its URL.

## Stop them independently

```sh
parcela -C "$demo/second" down
parcela -C "$demo/hello" status --wait
```

The first site still responds. Stop it with `parcela -C "$demo/hello" down`. To give up the two reserved names, [retire the registrations](/docs/worktrees#retire-a-checkout) in the local dashboard before removing the sample directories.

For a real project in Git or jj, use [a sibling checkout](/docs/worktrees) to work on two revisions.
