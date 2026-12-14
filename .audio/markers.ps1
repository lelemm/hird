Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -ReferencedAssemblies System.Drawing,System.Windows.Forms -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Drawing;
using System.Windows.Forms;
using System.Diagnostics;
public class Flash : Form {
  [DllImport("winmm.dll")] static extern int waveOutOpen(out IntPtr handle,int id,byte[] format,IntPtr cb,IntPtr user,int flags);
  [DllImport("winmm.dll")] static extern int waveOutPrepareHeader(IntPtr h,IntPtr header,int size);
  [DllImport("winmm.dll")] static extern int waveOutWrite(IntPtr h,IntPtr header,int size);
  [DllImport("winmm.dll")] static extern int waveOutGetPosition(IntPtr h,[In,Out] uint[] pos,int size);
  [DllImport("winmm.dll",CharSet=CharSet.Unicode)] static extern int waveOutGetDevCapsW(UIntPtr id,IntPtr info,int len);
  [StructLayout(LayoutKind.Sequential)] struct WaveHdr {
    public IntPtr ptr; public uint length,recorded; public IntPtr user; public uint flags,loops;public IntPtr next,reserved;
  }
  IntPtr h,header;
  int hs=Marshal.SizeOf(typeof(WaveHdr));
  uint[] pos=new uint[3];
  void Initialize(byte[] pcm){
    IntPtr caps=Marshal.AllocHGlobal(84);
    int id=-1;
    for(uint i=0;i<16;i++){
      if(waveOutGetDevCapsW(new UIntPtr(i),caps,84)==0 && Marshal.PtrToStringUni(IntPtr.Add(caps,8)).Contains("Remote Audio")){id=(int)i;break;}
    }
    Marshal.FreeHGlobal(caps);
    if(id<0)throw new Exception("No remote output");
    byte[] format=new byte[18]; Array.Copy(pcm,20,format,0,16);
    if(waveOutOpen(out h,id,format,IntPtr.Zero,IntPtr.Zero,0)!=0)throw new Exception("Open");
    WaveHdr wh=new WaveHdr();wh.length=(uint)(pcm.Length-44);wh.ptr=Marshal.AllocHGlobal((int)wh.length);
    Marshal.Copy(pcm,44,wh.ptr,(int)wh.length);
    wh.flags=12;wh.loops=2000;
    header=Marshal.AllocHGlobal(hs);
    Marshal.StructureToPtr(wh,header,false);
    if(waveOutPrepareHeader(h,header,hs)!=0)throw new Exception("Prepare");
  }
  int SampleTime(){
    pos[0]=2;
    if(waveOutGetPosition(h,pos,12)!=0)throw new Exception("Position");
    if(pos[0]==2)return (int)pos[1]/4410;
    if(pos[0]==4)return (int)pos[1]/17640;
    if(pos[0]==1)return (int)pos[1]/100;
    throw new Exception("Units");
  }

  Stopwatch clock;
  Timer t = new Timer();
  int n=-1;
  Random r=new Random(324);
  Bitmap bg;
  public Flash(){
    FormBorderStyle=FormBorderStyle.None; StartPosition=FormStartPosition.Manual;Bounds=new Rectangle(-40,-40,2400,1800); TopMost=true; DoubleBuffered=true;
    MemoryStream m=new MemoryStream(); BinaryWriter w=new BinaryWriter(m);
    w.Write(0x46464952); w.Write(36+352800);w.Write(0x45564157);w.Write(0x20746D66);w.Write(16);w.Write((short)1);w.Write((short)2);w.Write(44100);w.Write(176400);w.Write((short)4);w.Write((short)16);w.Write(0x61746164);w.Write(352800);
    for(int i=0;i<88200;i++){double phase=i*2*Math.PI/44100;short v=(short)(i%44100<4410?16000*Math.Sin(phase*997):2400*(Math.Sin(phase*220)+Math.Sin(phase*330)+Math.Sin(phase*554.37)));w.Write((short)(i<44100?v:0));w.Write((short)(i>=44100?v:0));}
    Initialize(m.ToArray());
    t.Interval=10; t.Tick+=delegate {int k=SampleTime();if(k!=n){n=k;Invalidate();} if(clock.ElapsedMilliseconds>=3000000)Close();};
  }
  protected override void OnShown(EventArgs e){base.OnShown(e);Bounds=new Rectangle(-40,-40,2400,1800);Activate();clock=Stopwatch.StartNew();if(waveOutWrite(h,header,hs)!=0)throw new Exception("Write");t.Start();}
  protected override void OnPaint(PaintEventArgs e){
    if(File.Exists(@"C:\Users\Public\busy")){
       if(bg==null){bg=new Bitmap(1500,950);using(Graphics g=Graphics.FromImage(bg))for(int i=0;i<40000;i++)using(Brush b=new SolidBrush(Color.FromArgb(r.Next(256),r.Next(256),r.Next(256))))g.FillRectangle(b,r.Next(1500),r.Next(950),12,10);}
       e.Graphics.DrawImageUnscaled(bg,-r.Next(128),-r.Next(64));
    }
    e.Graphics.FillRectangle(n>0 && n%10==0?Brushes.Lime:Brushes.Black,0,0,220,220);
  }
}
'@
[System.Windows.Forms.Application]::Run([Flash]::new())
