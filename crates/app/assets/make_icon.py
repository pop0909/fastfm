# 產生 FastFM 圖示：藍色圓角方塊＋黃色資料夾＋閃電；輸出 icon.png(256) 與 fastfm.ico(16..256)
from PIL import Image, ImageDraw
def draw(n):
    S=n*4  # 超取樣
    im=Image.new("RGBA",(S,S),(0,0,0,0)); d=ImageDraw.Draw(im)
    r=int(S*0.22)
    # 漸層底
    bg=Image.new("RGBA",(S,S))
    for y in range(S):
        t=y/S; c=(int(24+(0-24)*t),int(128+(90-128)*t),int(255+(200-255)*t),255)
        ImageDraw.Draw(bg).line([(0,y),(S,y)],fill=c)
    m=Image.new("L",(S,S),0); ImageDraw.Draw(m).rounded_rectangle([0,0,S-1,S-1],r,fill=255)
    im.paste(bg,(0,0),m)
    # 資料夾
    u=S/16
    d.rounded_rectangle([2.6*u,4.2*u,7.4*u,7*u],int(0.9*u),fill=(255,196,40,255))
    d.rounded_rectangle([2.6*u,5.4*u,13.4*u,12.6*u],int(1.1*u),fill=(255,208,64,255))
    d.rounded_rectangle([2.6*u,6.4*u,13.4*u,12.6*u],int(1.1*u),fill=(255,220,90,255))
    # 閃電
    bolt=[(9.2*u,6.6*u),(6.4*u,10.0*u),(8.2*u,10.0*u),(7.2*u,12.9*u),(10.4*u,9.0*u),(8.6*u,9.0*u),(9.8*u,6.6*u)]
    d.polygon(bolt,fill=(16,92,214,255))
    return im.resize((n,n),Image.LANCZOS)
big=draw(256); big.save("icon.png")
sizes=[16,20,24,32,40,48,64,128,256]
imgs=[draw(s) for s in sizes]
imgs[-1].save("fastfm.ico",format="ICO",sizes=[(s,s) for s in sizes],append_images=imgs[:-1])
