-- Rive's own projects, without its samples, tools and OpenGL.
local rive = os.getenv('RIVE_RUNTIME')
dofile('rive_build_config.lua')
dofile(rive .. '/renderer/premake5_pls_renderer.lua')
dofile(rive .. '/premake5.lua')
dofile(rive .. '/decoders/premake5.lua')
