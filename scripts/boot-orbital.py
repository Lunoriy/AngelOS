#!/usr/bin/env python3
# ORBITAL motion design (not a recording of a real boot).
# Requires numpy, OpenCV, Pillow and ffmpeg with libx264/libvpx-vp9.
import cv2,numpy as np,math,subprocess,pathlib
from PIL import Image
ROOT=pathlib.Path(__file__).resolve().parents[1]
P=ROOT/'build'/'boot-orbital'
P.mkdir(parents=True,exist_ok=True)
W,H,FPS,D=1280,800,30,9
src=np.asarray(Image.open(ROOT/'docs'/'images'/'banner-light.jpg').convert('L'));a=np.clip((246-src.astype('float32'))/236,0,1);a[a<.035]=0;m=np.rint(a*255).astype('uint8');y,x=np.where(m>20);m=m[y.min():y.max()+1,x.min():x.max()+1];split=365;symbol=m[:,:split];rest=m[:,split:];print(m.shape,flush=True)
X=np.arange(W,dtype='float32'); A=np.clip((X-426)/100,0,1); A=A*A*(3-2*A)
def R(t,a,b):
 z=max(0,min(1,(t-a)/(b-a)));return z*z*(3-2*z)
def L(a,b,t):return a+(b-a)*t
def V(v):return int(max(0,min(255,round(v))))
def line(im,p,q,v,w=1):
 if v>1:cv2.line(im,tuple(np.rint(np.array(p)*16).astype(int)),tuple(np.rint(np.array(q)*16).astype(int)),V(v),w,cv2.LINE_AA,shift=4)
def arc(im,c,rx,ry,rot,start,span,v,w=1):
 if v<1:return
 t=np.linspace(start,start+span,max(10,int(span*45)));x=rx*np.cos(t);y=ry*np.sin(t);co,si=math.cos(rot),math.sin(rot);pts=np.stack((c[0]+co*x-si*y,c[1]+si*x+co*y),1);cv2.polylines(im,[np.rint(pts*16).astype('int32')],False,V(v),w,cv2.LINE_AA,shift=4)
def paste(im,src,x,y,sc,op,front=None):
 if op<.001:return
 w,h=max(1,round(src.shape[1]*sc)),max(1,round(src.shape[0]*sc));x,y=round(x),round(y)
 if x<0 or y<0 or x+w>W or y+h>H:return
 b=cv2.resize(src,(w,h),interpolation=cv2.INTER_AREA).astype('float32')*op
 if front is not None:
  z=np.clip((front-(np.arange(w)[None,:]+.45*(h-np.arange(h)[:,None])))/25,0,1);b*=z*z*(3-2*z)
 roi=im[y:y+h,x:x+w];np.maximum(roi,np.rint(b).astype('uint8'),out=roi)
raw=['ffmpeg','-hide_banner','-loglevel','error','-y','-f','rawvideo','-pixel_format','rgba','-video_size','1280x800','-framerate','30','-i','-']
cmd=raw+['-filter_complex','[0:v]split=2[a][b];[a]format=yuva420p[alpha];color=c=black:s=1280x800:r=30[bg];[bg][b]overlay=shortest=1:format=auto,format=yuv420p[preview]','-map','[alpha]','-c:v','libvpx-vp9','-pix_fmt','yuva420p','-b:v','0','-crf','20','-deadline','good','-cpu-used','6','-threads','4','-row-mt','1','-an',str(P/'AngelOS_Orbital_Alpha.webm'),'-map','[preview]','-c:v','libx264','-preset','fast','-crf','17','-threads','4','-movflags','+faststart','-an',str(P/'AngelOS_Orbital.mp4')]
p=subprocess.Popen(cmd,stdin=subprocess.PIPE);frames=[]
for i in range(D*FPS):
 t=i/FPS;im=np.zeros((H,W),np.uint8);c=(865,400);intro=R(t,.1,.8)*(1-R(t,3.2,4.35));g=R(t,.15,1.65);r=L(45,235,g);theta=-2.7+t*2.15
 for j in range(3):
  rot=-.25+j*.15;rx=r*(1+j*.075);ry=r*(.48+j*.12);ph=theta+j*2.05;span=L(.2,1.9,g)
  arc(im,c,rx,ry,rot,0,math.tau,(15+8*j)*intro);arc(im,c,rx,ry,rot,ph,span,[240,135,80][j]*intro,2 if j==0 else 1)
 for j in range(32):
  a=j*math.tau/32-t*.14;rr=L(95,277,g);dr=12 if j%4==0 else 4;line(im,(c[0]+math.cos(a)*rr,c[1]+math.sin(a)*rr*.68),(c[0]+math.cos(a)*(rr+dr),c[1]+math.sin(a)*(rr+dr)*.68),intro*(85 if j%4==0 else 34))
 scan=R(t,.95,1.3)*(1-R(t,2.4,2.95));h=L(620,1100,R(t,1,2.55));line(im,(h-70,448),(h+35,343),scan*170);line(im,(h+35,343),(h+115,343),scan*65)
 d=R(t,3.35,4.85);sc=L(.83,.43,d);sx=L(c[0]-split*.83/2,575,d);sy=400-m.shape[0]*sc/2;fade=1-R(t,7.35,8.65)
 front=L(-8,split*sc+.45*m.shape[0]*sc+30,R(t,1.15,2.6)) if t<2.6 else None;paste(im,symbol,sx,sy,sc,R(t,1,1.5)*fade,front)
 move=R(t,3.1,3.55)*(1-R(t,4.85,5.3))
 for j in range(3):
  xx=L(570,1190,d); yy=310+j*91;line(im,(xx-90-j*13,yy+22),(xx+17,yy-5),move*(108-j*27))
 if t>4.5:
  fr=L(-12,rest.shape[1]*sc+.45*m.shape[0]*sc+30,R(t,4.55,5.25)) if t<5.25 else None;paste(im,rest,sx+split*sc,sy,sc,R(t,4.5,4.8)*fade,fr)
 hold=R(t,4.65,5.35)*(1-R(t,7.0,8.0));x0,x1,y0,y1=548,1196,291,509
 for x,y,dx,dy in [(x0,y0,1,1),(x1,y0,-1,1),(x0,y1,1,-1),(x1,y1,-1,-1)]:
  length=L(7,25,R(t,4.6,5.6));line(im,(x,y),(x+dx*length,y),hold*115);line(im,(x,y),(x,y+dy*length),hold*115)
 for y in [y0,y1]:line(im,(x0+40,y),(x1-40,y),hold*22)
 for j in range(18):
  xx=x0+45+j*32;line(im,(xx,y1+13),(xx,y1+13+(6 if j%3==0 else 3)),hold*48)
 for j,y in enumerate([y0,y1]):
  u=((t-5)*.62+j*.5)%1;xx=L(x0+48,x1-48,u);line(im,(xx-30,y),(xx+30,y),math.sin(math.pi*u)**1.5*hold*190)
 end=R(t,7,7.55)*(1-R(t,7.8,8.8));e=R(t,7.1,8.65)
 for j in range(2):arc(im,c,L(172,330,e),L(87,160,e),-.2+j*.4,(-1 if j==0 else 2.2)+e*1.8,.85*(1-e)+.1,end*135)
 im=np.rint(im.astype('float32')*A[None,:]).astype('uint8');panel=R(t,5,5.8)*(1-R(t,7.5,8.6));alpha=np.rint((A+(1-A)*panel*.18)*255).astype('uint8');im=np.maximum(im,np.rint((1-A)*panel*20).astype('uint8')[None,:]);frame=np.empty((H,W,4),np.uint8);frame[:,:,:3]=im[:,:,None];frame[:,:,3]=alpha[None,:]
 if i in [30,65,100,135,175,240]:
  rgb=np.rint(im.astype('float32')*alpha[None,:]/255).astype('uint8');f=Image.fromarray(rgb).convert('RGB');frames.append(f)
  if i==175:f.save(P/'AngelOS_Orbital_Preview.png')
 p.stdin.write(frame.tobytes())
p.stdin.close()
if p.wait()!=0: raise SystemExit("ffmpeg encoding failed")
contact=Image.new('RGB',(960,400));
for i,f in enumerate(frames):contact.paste(f.resize((320,200),Image.Resampling.LANCZOS),(i%3*320,i//3*200))
contact.save(P/'AngelOS_Orbital_Storyboard.png')
