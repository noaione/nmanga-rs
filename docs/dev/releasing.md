# releasing

How a release is made, and how it reaches `nmanga update`.

## how it works

`nmanga update` only talks to `https://ember.serik.at/nmanga`, which is Cloudflare in front of a Wasabi
bucket:

```text
manifest.json                    the releases that can be installed
v0.3.0/nmanga-linux-x64.zip
v0.3.0/nmanga-macos-arm64.zip
v0.3.0/nmanga-windows-x64.zip
latest.json                      only for 0.1.0, see below
```

```json
{
  "releases": [
    {
      "version": "0.3.0",
      "notes": "https://github.com/noaione/nmanga-rs/releases/tag/v0.3.0",
      "needs": "0.1.0",
      "files": [
        {
          "platform": "linux-x64",
          "format": "zip",
          "path": "v0.3.0/nmanga-linux-x64.zip",
          "size": 123456789,
          "signature": "..."
        }
      ]
    }
  ]
}
```

nmanga takes the newest release that is newer than itself, if it is at least the version in `needs`, and in
it the first file for its system with a `format` that it knows:

- `zip`: every file at the top of it is put next to `nmanga`, and what is in a folder is left out. It has to
  have `nmanga`, or `nmanga.exe` on Windows.
- `exe`: `nmanga` itself. The script does not publish these.

It skips what it does not know, so there can be more systems, formats and fields later. Versions such as
`1.0.0-beta.1` are skipped too. If there is a newer release but none that it can install, it says so.

### when older versions cannot install a release

This is so if the key changes, or a zip needs more than being unpacked. Raise `NEEDS` in
`scripts/publish_update.py`, at most to the version that was published last. Older versions then install that
one first, and the new one with the next `nmanga update`. The script keeps releases in the manifest that are
needed as such a step.

### 0.1.0

0.1.0 only knows `latest.json`, with `nmanga` on its own. Up to 0.2.0 the script writes it too, and leaves it
alone after that. So 0.1.0 updates to 0.2.0 first, and what is in `v0.2.0/` has to stay. Once 0.2.0 is out,
take the files without `.zip` out of `release.yml`, `create_changelog.py` and `docs/setup.md`.

### what is trusted

The window reads `manifest.json` too, each time it opens. That can be turned off in its settings.

The server is not trusted. Every binary has the public key from `crates/nmanga/update.pub` inside and
only installs what the secret key signed. The version, the system and the format are signed too, so an old
release cannot be passed off as a new one. Whoever controls the server can still hide that there is an update,
or change the link to the notes.

The address and the key are in every binary that is out. If the address changes, those binaries cannot update
anymore. A new key needs [a step in between](#when-older-versions-cannot-install-a-release), signed with the
old one. The script checks what it signed with `update.pub`, so for that release it has to use the old
`update.pub`.

## making a release

1. Set the version in `Cargo.toml` and `CHANGELOG.md`, commit, and push a tag such as `v0.1.0`.
2. Run the `Release builds` workflow on that tag. It makes a draft of a release, with the zips and
   `THIRD-PARTY-LICENSES.txt`. That is written by `scripts/third_party_licenses.py`.
3. Try the zips of the draft, then publish it on GitHub.
4. `Publish the update` starts by itself. Approve it, and it signs the files and uploads them, with
   `manifest.json` last.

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
default. Leave `manifest.json` and `latest.json` out of it, or updates show up late.
