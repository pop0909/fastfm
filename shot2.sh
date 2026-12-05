#!/bin/bash
# 用法：shot2.sh 輸出檔名 等待秒數 設定JSON(或 -) [exe 參數...]
export WINEDEBUG=-all WINEPREFIX=$HOME/.wine-fastfm DISPLAY=:99
SD=$WINEPREFIX/drive_c/users/box/AppData/Roaming/fastfm
out=$1; wait=$2; cfg=$3; shift 3
mkdir -p "$SD"
[ "$cfg" != "-" ] && echo "$cfg" > "$SD/settings.json"
FASTFM_LOG=${FASTFM_LOG:-/tmp/ff.log} wine /workspace/fastfm/target/x86_64-pc-windows-gnu/release/fastfm.exe "$@" >/dev/null 2>&1 &
sleep "$wait"
if [ -n "$ACTIONS" ]; then eval "$ACTIONS"; sleep 1.2; fi
import -window root -crop 1300x800+0+0 +repage "/workspace/fastfm-shots/$out"
[ -z "$KEEP" ] && { wineserver -k 2>/dev/null; sleep 1; }
true
