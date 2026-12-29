# releasing

How a release is made, and how it reaches `nmanga update`.

## how it works

`nmanga update` only talks to `https://ember.serik.at/nmanga`, which is Cloudflare in front of a Wasabi
bucket:

```text
latest.json                      the newest version, with the size and signature of each file
v0.2.0/nmanga-linux-x64.zip
v0.2.0/nmanga-macos-arm64.zip
v0.2.0/nmanga-windows-x64.zip
v0.2.0/nmanga-linux-x64
v0.2.0/nmanga-macos-arm64
v0.2.0/nmanga-windows-x64.exe
```

`latest.json` has two lists. `archives` has the zips with `nmanga` and `nmanga-gui`, which every version
after 0.1.0 takes. `files` has `nmanga` on its own for 0.1.0, which knows nothing else, and for a system
that has no zip. Without `files`, 0.1.0 cannot update anymore. To stop making them, take `files` out of
`FILES` in `scripts/publish_update.py`, and the files out of `release.yml` and `create_changelog.py`.

The window reads `latest.json` too, each time it opens. That can be turned off in its settings.

The server is not trusted. Every binary has the public key from `crates/nmanga/update.pub` inside and
only installs what the secret key signed. The version, the system and whether it is a zip are signed too, so
an old release cannot be passed off as a new one. Whoever controls the server can still hide that there is an update.

The address and the key are in every binary that is out. If either changes, those binaries cannot
update anymore.

## making a release

1. Set the version in `Cargo.toml` and `CHANGELOG.md`, commit, and push a tag such as `v0.1.0`.
2. Run the `Release builds` workflow on that tag. It makes a draft of a release, with the zips, the binaries and
   `THIRD-PARTY-LICENSES.txt`. That is written by `scripts/third_party_licenses.py`.
3. Try the zips of the draft, then publish it on GitHub.
4. `Publish the update` starts by itself. Approve it, and it signs the files and uploads them, with
   `latest.json` last.

A pre-release is not offered as an update. To take a release back, publish a newer one: nmanga never
goes to an older version.

## setting it up

This is needed once.

### the key

With [minisign](https://jedisct1.github.io/minisign/) 2.0 or newer, in a folder outside of the repository:

```sh
minisign -G -W -p update.pub -s update.key
```

This makes a key for SLH-DSA, which quantum computers are not expected to break. Do not add `-E`, which
makes one for Ed25519. `-W` leaves out the password, which would have to be stored next to the key anyway.

Commit `update.pub` as `crates/nmanga/update.pub`, and keep a copy of `update.key` somewhere safe and
offline. Without it, nobody who has nmanga can update again.

### the bucket

Everyone may read the files in `nmanga/`, but not list them or see the rest of the bucket. This is the
bucket policy. Saving it replaces the one that is there, so add to that one if there is any:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "ReadNmangaReleases",
      "Effect": "Allow",
      "Principal": { "AWS": "*" },
      "Action": "s3:GetObject",
      "Resource": "arn:aws:s3:::ember.serik.at/nmanga/*"
    }
  ]
}
```

Wasabi only allows this for some accounts, see
[its documentation](https://docs.wasabi.com/docs/public-access-enabledisable).

### the user for uploads

A Wasabi user of its own, with programmatic access only, no group, and only this policy:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "UploadNmangaReleases",
      "Effect": "Allow",
      "Action": ["s3:PutObject", "s3:AbortMultipartUpload"],
      "Resource": "arn:aws:s3:::ember.serik.at/nmanga/*"
    }
  ]
}
```

It cannot delete, list or read anything, or touch the rest of the bucket. It can overwrite a release, but
not sign one.

### GitHub

In the settings of the repository, make an environment named `release`. Let only tags that match `v*` use
it, and require an approval. Then store the secrets in it. The first two commands ask for the value:

```sh
gh secret set WASABI_ACCESS_KEY_ID --env release
gh secret set WASABI_SECRET_ACCESS_KEY --env release
gh secret set MINISIGN_KEY --env release < update.key
```

### Cloudflare

`ember` is a proxied `CNAME` to `s3.eu-central-1.wasabisys.com`. A cache rule for paths that start with
`/nmanga/v` makes them eligible for the cache, as Cloudflare does not store files without an extension by
default. Leave `latest.json` out of it, or updates show up late.
