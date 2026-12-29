# Compile and link the player. Run from the build folder.
set -e
flags=$(grep -m1 '^CXXFLAGS=' out/build_rive.ninja | cut -d= -f2- | sed 's#\.\./\.\./#../#g; s/-Werror//; s/ -MD / /; s/ -MP / /')
clang++ $flags -I../rive-runtime/renderer/include -I../rive-runtime/renderer/src -c -o out/player.o "$1"
[ "$2" = check ] && exit 0
clang++ --target=x86_64-pc-windows-msvc -shared -fuse-ld=lld -o out/smooth-rive.dll out/player.o \
  $(ls out/*.lib | grep -v player) -ld3d11 -ldxgi -ldxguid -ld3d12 -lole32 -luser32 -ladvapi32 -lws2_32 -lbcrypt -lwinmm \
  -Wl,/OPT:REF,/OPT:ICF,/IMPLIB:out/player.imp
