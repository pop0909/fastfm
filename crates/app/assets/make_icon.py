# 產生正式圖示（使用者選的候選 3：純黑底、白色麥克筆 F、桃紅到紫底線；32px 以下拿掉底線並加粗）
# 輸出：fastfm.ico（多尺寸，exe 內嵌）、icon48.png（視窗標題列／工作列）、icon.png（256 預覽）
import os
from make_icon_candidates import cand3
HERE = os.path.dirname(os.path.abspath(__file__))
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
imgs = {s: cand3(s) for s in sizes}  # 每個尺寸各自繪製，不是由 256 縮小
imgs[256].save(os.path.join(HERE, "icon.png"))
# 視窗圖示：Windows 會再縮成 16（標題列）／32～48（工作列），用不帶底線的粗體版才清楚
cand3(48, small=True).save(os.path.join(HERE, "icon48.png"))
imgs[256].save(os.path.join(HERE, "fastfm.ico"), format="ICO", sizes=[(s, s) for s in sizes],
               append_images=[imgs[s] for s in sizes if s != 256])
