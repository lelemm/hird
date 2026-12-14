$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class InputTest {
 [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)] public struct Caps {
    public ushort mid,pid;
    public uint ver;
    [MarshalAs(UnmanagedType.ByValTStr,SizeConst=32)] public string name;
    public uint formats; public ushort channels,reserved;
 }
 [StructLayout(LayoutKind.Sequential)] public struct Header {
    public IntPtr data;
    public int len,recorded;
    public IntPtr user;
    public uint flags, loops;
    public IntPtr next,reserved;
 }
 [DllImport("winmm.dll")] public static extern uint waveInGetNumDevs();
 [DllImport("winmm.dll",CharSet=CharSet.Unicode)] public static extern int waveInGetDevCaps(UIntPtr id, out Caps caps,int len);
 [DllImport("winmm.dll")] public static extern int waveInOpen(out IntPtr h,int id,byte[] fmt,IntPtr cb,IntPtr data,int flags);
 [DllImport("winmm.dll")] public static extern int waveInPrepareHeader(IntPtr h, IntPtr header,int len);
 [DllImport("winmm.dll")] public static extern int waveInAddBuffer(IntPtr h, IntPtr header,int len);
 [DllImport("winmm.dll")] public static extern int waveInStart(IntPtr h);
 [DllImport("winmm.dll")] public static extern int waveInReset(IntPtr h);
 [DllImport("winmm.dll")] public static extern int waveInUnprepareHeader(IntPtr h, IntPtr header,int len);
 [DllImport("winmm.dll")] public static extern int waveInClose(IntPtr h);
 public static string Run() {
    var n=waveInGetNumDevs(); int remote=-1;
    for(uint i=0;i<n;i++){Caps c; if(waveInGetDevCaps((UIntPtr)i,out c,Marshal.SizeOf(typeof(Caps)))==0 && c.name.Contains("Remote Audio")) remote=(int)i;}
    if(remote<0)return "no remote input of "+n;
    var f=new byte[]{1,0,1,0,128,62,0,0,0,125,0,0,2,0,16,0,0,0};
    IntPtr h; int rc=waveInOpen(out h,remote,f,IntPtr.Zero,IntPtr.Zero,0);
    if(rc!=0)return "open failed "+rc;
    int sz=Marshal.SizeOf(typeof(Header));
    var ptrs=new IntPtr[10];var block=new short[320];
    for(int i=0;i<ptrs.Length;i++){
      var p=ptrs[i]=Marshal.AllocHGlobal(sz);
      Marshal.StructureToPtr(new Header{data=Marshal.AllocHGlobal(640),len=640},p,false);
      if((rc=waveInPrepareHeader(h,p,sz))!=0)return "prepare "+rc;
      if((rc=waveInAddBuffer(h,p,sz))!=0)return "add "+rc;
    }
    if((rc=waveInStart(h))!=0)return "start "+rc;
    var sw=System.Diagnostics.Stopwatch.StartNew();int count=0;bool prior=false;
    using(var file=new System.IO.StreamWriter(@"C:\Users\Public\hird-mark-times.txt")){
      while(sw.ElapsedMilliseconds<60000) {
        var p=ptrs[count%10];var hdr=(Header)Marshal.PtrToStructure(p,typeof(Header));
        if((hdr.flags&1)==0){System.Threading.Thread.Sleep(1);continue;}
        var now=DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        Marshal.Copy(hdr.data,block,0,hdr.recorded/2);
        bool present=Array.Exists(block,x=>Math.Abs((int)x)>5000);
        if(present&&!prior){file.WriteLine(now);file.Flush();}prior=present;
        count++; if(waveInAddBuffer(h,p,sz)!=0)break;
      }
    }
    waveInReset(h);
    foreach(var p in ptrs){waveInUnprepareHeader(h,p,sz);Marshal.FreeHGlobal(((Header)Marshal.PtrToStructure(p,typeof(Header))).data);Marshal.FreeHGlobal(p);}
    waveInClose(h);return "completed "+count;
 }
}
'@
[InputTest]::Run() | Set-Content 'C:\Users\Public\hird-input-result.txt'
