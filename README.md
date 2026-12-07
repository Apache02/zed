# Zed (personal fork)

> **This is an unofficial, personal fork of [Zed](https://github.com/zed-industries/zed)**
> (the original project, referred to below as "upstream").
> It is not affiliated with or endorsed by Zed Industries, Inc.
> If you want Zed, use the [official releases](https://zed.dev/download).

I moved to Zed from JetBrains IDEs and keep this fork to add the workflows I miss.
Some of them the upstream maintainers have declined, or not prioritised, and I'd rather
not wait. The changes are written with the help of an AI agent and tested by me,
not reviewed line by line, so they don't meet upstream's contribution requirements.

## What to expect

- **Built for one person.** The fork exists for my daily use. There is no support,
  no roadmap, no release schedule, and no promise that anything works on your machine.
- **Pull requests and issues are not being accepted.** Feel free to fork it yourself,
  or take any idea or commit and propose it to the original project. It is all GPL.
- **Stays close to the original.** The `upstream-sync` branch is an exact copy of
  the official `zed-industries/zed` `main` branch, and `main` here is that plus
  my changes. I only build and test on Linux.

## What differs from the original

Mostly the git blame gutter, SVG and Markdown preview, and the project panel.
The full list, with settings and credits to the original authors, is in
[FORK_CHANGES.md](./FORK_CHANGES.md).

## Installing

`main` is built automatically at night for x86_64 Linux, on Ubuntu 24.04, so it
needs glibc 2.39 or newer. Only the two most recent builds are kept, as the
`latest` and `prev` [releases](https://github.com/Apache02/zed/releases).

```sh
script/install-fork        # the latest build
script/install-fork prev   # go back to the one before it
```

This installs into `~/.local`, replacing `~/.local/bin/zed`.

## Building

Same as the original, see [Building Zed for Linux](./docs/src/development/linux.md):

```sh
cargo build -p zed -p cli
target/debug/zed
```

## Licensing

Zed's source is licensed primarily under GPL-3.0-or-later, with Apache-2.0
components where marked (see `LICENSE-GPL`, `LICENSE-APACHE`). My changes are
under the same terms. All credit for Zed belongs to Zed Industries and its contributors.
