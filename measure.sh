#!/bin/bash
# 用法：measure.sh exe 資料夾 標籤   → 印出 list total_ms、閒置 RSS、10 秒 CPU ticks
export WINEDEBUG=-all WINEPREFIX=$HOME/.wine-fastfm DISPLAY=:99
exe=$1; dir=$2; tag=$3
SD=$WINEPREFIX/drive_c/users/box/AppData/Roaming/fastfm; mkdir -p $SD
echo "{\"theme\":\"Light\",\"show_preview\":true${EXTRA}}" > $SD/settings.json
log=/tmp/m-$tag.log; rm -f $log
FASTFM_LOG=$log wine "$exe" "$dir" --single >/dev/null 2>&1 &
sleep 14
pid=$(for p in $(pgrep -f 'fastfm'); do echo "$(awk '/VmRSS/{print $2}' /proc/$p/status 2>/dev/null) $p"; done | sort -n | tail -1 | awk '{print $2}')
rss=$(awk '/VmRSS/{print $2}' /proc/$pid/status)
t1=$(awk '{print $14+$15}' /proc/$pid/stat); sleep 10; t2=$(awk '{print $14+$15}' /proc/$pid/stat)
echo "$tag rss_kb=$rss cpu_ticks_10s=$((t2-t1)) $(rg -o 'entries=\d+ enum_ms=[\d.]+ sort_ms=[\d.]+ total_ms=[\d.]+' $log | tail -1)"
wineserver -k; sleep 2
