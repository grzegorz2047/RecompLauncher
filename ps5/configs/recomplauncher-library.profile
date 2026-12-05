; RecompLauncher TV frontend inside the PS5 Wine runtime.
[application]
id = recomplauncher-library
name = RecompLauncher
executable = C:\RecompLauncher\recomp-launcher-ps5.exe
working_directory = C:\RecompLauncher
dll_overrides = d3d12,d3d12core,dxgi,d3d11=n,b
prefix = default
runtime = wine-wow64
architecture = pe64
graphics = dxvk

[display]
desktop = 1920x1080

[input]
mode = xinput

[debug]
winedebug = err+all
env = VKD3D_SHADER_CACHE_PATH=C:/RecompLauncher/cache/library
env = VKD3D_DEBUG=warn
env = VKD3D_LOG_FILE=C:/RecompLauncher/vkd3d-library.log
env = DXVK_LOG_PATH=C:/RecompLauncher
