#!/bin/bash
# 用法：shot.sh 輸出檔名 等待秒數 [exe 參數...]   （在 Xvfb :99 + wine 下執行並截圖）
export WINEDEBUG=-all WINEPREFIX=$HOME/.wine-fastfm DISPLAY=:99
out=$1; wait=$2; shift 2
FASTFM_LOG=${FASTFM_LOG:-/tmp/ff.log} wine /workspace/fastfm/target/x86_64-pc-windows-gnu/release/fastfm.exe "$@" >/dev/null 2>&1 &
sleep "$wait"
[ -n "$KEYS" ] && { for k in $KEYS; do xdotool key --clearmodifiers "$k"; sleep 0.6; done; sleep 1; }
import -window root "/workspace/fastfm-shots/$out"
[ -z "$KEEP" ] && { wineserver -k 2>/dev/null; sleep 1; }
true
