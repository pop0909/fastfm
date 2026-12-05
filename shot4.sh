#!/bin/bash
# 截圖 1300x800 裁切自 1600x900 螢幕
export WINEDEBUG=-all WINEPREFIX=$HOME/.wine-fastfm DISPLAY=:99
SD=$WINEPREFIX/drive_c/users/box/AppData/Roaming/fastfm
EXE=/workspace/fastfm/target/x86_64-pc-windows-gnu/release/fastfm.exe
start(){ mkdir -p "$SD"; echo "$1" > "$SD/settings.json"; shift; FASTFM_LOG=/tmp/ff4.log wine $EXE "$@" >/dev/null 2>&1 & sleep 8; }
# 座標＝截圖縮圖（1024 寬）座標，換算回實際像素
c(){ python3 -c "print(round($1/0.78769))"; }
click(){ xdotool mousemove $(c $1) $(c $2) click 1; sleep 0.8; }
rclick(){ xdotool mousemove $(c $1) $(c $2) click 3; sleep 0.8; }
dbl(){ xdotool mousemove $(c $1) $(c $2) click --repeat 2 --delay 80 1; sleep 1.2; }
move(){ xdotool mousemove $(c $1) $(c $2); sleep 0.6; }
key(){ xdotool key "$@"; sleep 0.8; }
typ(){ xdotool type --delay 40 "$1"; sleep 0.8; }
snap(){ sleep ${2:-0.6}; import -window root -crop 1300x800+0+0 +repage "$( [[ $1 == /* ]] && echo $1 || echo /workspace/fastfm-shots/$1 )"; }
stop(){ wineserver -k 2>/dev/null; sleep 1; }
settings(){ # $1 左窗格路徑（JSON 跳脫）$2 view $3 其他欄位
cat <<J
{"theme":"Light","dual":false,"show_nav":true,"nav_width":200.0,"show_preview":${PREV:-false},"preview_width":300.0,"default_view":"$2","auto_refresh":true,"panes":[{"tabs":[{"path":"$1","view":"$2"}],"active":0}],"active_pane":0 $3}
J
}
