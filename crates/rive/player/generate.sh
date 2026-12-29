premake5 ninja --config=release --out=out --no-lto --windows_runtime=static --with_rive_text --with_rive_layout --with_rive_canvas --with_rive_scripting --scripting_vm=both --with_rive_script_libraries --with_rive_audio=system --with_rive_opus --no_gl
sed -i -E '/^C(XX)?FLAGS=/s/ -g / -ffunction-sections -fdata-sections /' out/*.ninja
