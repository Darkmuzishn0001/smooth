# smooth-rive.dll

Rive's own player (MIT) with everything a file can ask for (state machines, data binding, text,
layouts, pictures, sound, scripts, shaders) behind the few functions of `player.cpp`. Smooth loads
it only when there is an `icons.riv`, and works without it.

It is built by hand, as it needs a C++ compiler and changes only with a new version of Rive. All of
it lives in `target/rive`, which Git ignores:

| Folder | What | Version |
|---|---|---|
| `rive-runtime` | github.com/rive-app/rive-runtime | 5fc9904 |
| `deps` | what Rive fetches by itself | |
| `tools/premake`, `tools/premake-ninja` | premake 5 and its ninja module | |
| `tools/llvm` | clang, lld, llvm-lib | 23.1.7 |
| `tools/py` | Python packages `ply` and `zstandard` | |

Visual Studio's C++ tools and the Windows SDK come from the computer: see `env.sh` for their
folders. Then, in Git Bash at the top of the repository:

```sh
. crates/rive/player/env.sh
mkdir -p target/rive/build && cp crates/rive/player/premake5.lua target/rive/build && cd target/rive/build
bash ../../../crates/rive/player/generate.sh && ninja -C out   # Rive itself, only for a new version
bash ../../../crates/rive/player/player.sh ../../../crates/rive/player/player.cpp
cp out/smooth-rive.dll ..
```

`cargo run -p smooth-rive --example look -- target/rive some.riv` shows what is in a file and what
playing it costs. Whoever changes a function in `player.cpp` raises `VERSION` there and in
`src/player.rs`.
