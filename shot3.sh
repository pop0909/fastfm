#!/bin/bash
# 單一 wine 工作階段多張截圖：source 後使用 start/snap/click/dbl/key/stop
export WINEDEBUG=-all WINEPREFIX=$HOME/.wine-fastfm DISPLAY=:99
SD=$WINEPREFIX/drive_c/users/box/AppData/Roaming/fastfm
start(){ mkdir -p "$SD"; echo "$1" > "$SD/settings.json"; shift; FASTFM_LOG=/tmp/ff3.log wine /workspace/fastfm/target/x86_64-pc-windows-gnu/release/fastfm.exe "$@" >/dev/null 2>&1 & sleep 8; }
# 座標為截圖縮圖(1024 寬)座標，換算回實際
c(){ python3 -c "print(round($1/0.78769))"; }
click(){ xdotool mousemove $(c $1) $(c $2) click 1; sleep 0.8; }
rclick(){ xdotool mousemove $(c $1) $(c $2) click 3; sleep 0.8; }
dbl(){ xdotool mousemove $(c $1) $(c $2) click --repeat 2 --delay 80 1; sleep 1.2; }
key(){ xdotool key "$@"; sleep 0.8; }
typ(){ xdotool type --delay 40 "$1"; sleep 0.8; }
snap(){ sleep ${2:-0.6}; import -window root -crop 1300x800+0+0 +repage "$( [[ $1 == /* ]] && echo $1 || echo /workspace/fastfm-shots/$1 )"; }
stop(){ wineserver -k 2>/dev/null; sleep 1; }
