@echo off
call "C:\Program Files\Microsoft Visual Studio\18\Community\Common7\Tools\vsdevcmd.bat" -arch=amd64
cd /d C:\Users\endle\OneDrive\Desktop\Elosense\src-tauri
cargo build