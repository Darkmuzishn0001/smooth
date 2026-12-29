# Where the parts are. `. crates/rive/player/env.sh` in Git Bash, before anything else here.
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd); root=$(cd "$here/../../../target/rive" && pwd); win=$(cygpath -m "$root")
export RIVE_RUNTIME="$win/rive-runtime" PREMAKE_PATH="$win/tools/premake-ninja;$win/rive-runtime/build" DEPENDENCIES="$win/deps" PYTHONPATH="$win/tools/py"
export FXC="${FXC:-C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\fxc.exe}"
export VCToolsInstallDir="${VCToolsInstallDir:-C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC\14.44.35207\\}"
export PATH="$here:$root/tools/premake:$root/tools/llvm/bin:/c/Program Files/Microsoft Visual Studio/2022/Community/Common7/IDE/CommonExtensions/Microsoft/CMake/Ninja:$PATH"
# Rive's patches need the line endings their files were written with.
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.autocrlf GIT_CONFIG_VALUE_0=false
