// owwfd_relay.cpp - PLAINTEXT transport relay at the ssl_stream boundary.
//
// Transport: wfd (0x298D6D8) -> byte-stream (wfd+0x80, vtable 0x298E2F8) -> ssl_stream at
// [bs+0x48] (vtable 0x298BED8). ssl_stream ABI: slot 0x10 = recv(this,dst,max,*out)->0 ok,
// slot 0x18 = send(this,buf,len,*out)->0 ok. bs.write hands PLAINTEXT to [bs+0x48].send.
//
// The byte-stream's send closure (0x21758a0) gates outbound on bs.state (slot1 [bs+0x20]) == 1.
// So: FORCE bs slot1 -> 1  => the client believes connected and writes PLAINTEXT (no TLS):
//   first a WebSocket upgrade "GET / HTTP/1.1 ... Upgrade: websocket", then BGS-over-WS frames.
// We swap [bs+0x48].send/recv to a byte-pipe: send -> our TCP socket to 127.0.0.1:1119 (the Go
// bnet server, --plaintext, which does the WS upgrade + BGS), recv <- that socket. TLS never runs.
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include "gallery_roster.h"
#include "gallery_preview.h"
#include <cstdint>
#include <cstdio>
#include <cstdarg>
#include <cstdlib>
#include <cstring>
#include <string>
#ifdef _MSC_VER
#pragma comment(lib,"ws2_32.lib")
#endif
typedef uint64_t u64; typedef uint32_t u32; typedef uint16_t u16; typedef uint8_t u8; typedef int64_t i64;

static HINSTANCE g_module = nullptr;
static const u64 BS_VT=0x298E2F8ULL;          // byte-stream vtable
static const int SOCK_RECV_SLOT=2;            // [sockvt+0x10]
static const int SOCK_SEND_SLOT=3;            // [sockvt+0x18]
static const int VT_COPY=64;
static const u32 SRV_IP=0x7F000001;           // 127.0.0.1
static const u16 SRV_PORT=1119;
static const u16 DEFAULT_RELAY_PORT=21119;
static u16 g_relayPort=DEFAULT_RELAY_PORT;     // BGS WebSocket endpoint, separate from the stall

static u64 g_base=0,g_imgHi=0; static FILE* g_log=nullptr; static CRITICAL_SECTION g_cs, g_mapCs;
static u64 g_bsVA=0, g_sockVtOrig=0; static u64* g_sockVtHeap=nullptr; static u64* g_bsVtHeap=nullptr;
static bool g_isWine=false;
static HANDLE g_galleryOwnerMutex=nullptr;
static volatile LONG g_swaps=0,g_send=0,g_recv=0,g_stateCalls=0,g_wsaInit=0,g_relayErr=0;

// client-sock -> relay TCP socket (routed to the byte-stream's OWN target port)
struct Relay{ u64 cs; u16 port; SOCKET s; };
static Relay g_relays[64]; static int g_nRelays=0;

static void L(const char* f,...){char b[1600];va_list a;va_start(a,f);_vsnprintf(b,sizeof b-1,f,a);va_end(a);b[sizeof b-1]=0;EnterCriticalSection(&g_cs);if(g_log){fprintf(g_log,"[wfd] %s\n",b);fflush(g_log);}OutputDebugStringA("[wfd] ");OutputDebugStringA(b);OutputDebugStringA("\n");LeaveCriticalSection(&g_cs);}
#ifdef _MSC_VER
static u64 rd64(void* a,u64 dv=0){u64 r;__try{r=*(volatile u64*)a;}__except(EXCEPTION_EXECUTE_HANDLER){return dv;}return r;}
static u32 rd32(void* a,u32 dv=0){u32 r;__try{r=*(volatile u32*)a;}__except(EXCEPTION_EXECUTE_HANDLER){return dv;}return r;}
static bool scanRead64(void* a,u64* r){__try{*r=*(volatile u64*)a;}__except(EXCEPTION_EXECUTE_HANDLER){return false;}return true;}
static void scanWrite64(void* a,u64 v){__try{*(volatile u64*)a=v;}__except(EXCEPTION_EXECUTE_HANDLER){}}
#else
enum class WriteResult { ok, none, partial };
static bool readLocal(const void* a,void* dst,SIZE_T size){SIZE_T n=0;return ReadProcessMemory(GetCurrentProcess(),a,dst,size,&n)&&n==size;}
static u64 rd64(void* a,u64 dv=0){u64 r;return readLocal(a,&r,sizeof r)?r:dv;}
static u32 rd32(void* a,u32 dv=0){u32 r;return readLocal(a,&r,sizeof r)?r:dv;}
static bool scanRead64(void* a,u64* r){return readLocal(a,r,sizeof *r);}
static WriteResult scanWrite64(void* a,u64 v){
    SIZE_T n=0;
    if(WriteProcessMemory(GetCurrentProcess(),a,&v,sizeof v,&n)&&n==sizeof v)return WriteResult::ok;
    return n==0?WriteResult::none:WriteResult::partial;
}
#endif
static inline bool inImage(u64 p){return g_base<=p&&p<g_imgHi;}
static inline bool inHeap(u64 p){
    if((p&7)!=0)return false;
    if(p>=0x0000010000000000ULL&&p<0x00007FF000000000ULL)return true;
    return g_isWine&&p>=0x00010000ULL&&p<0x80000000ULL;
}
static void hexlog(const char* tag,const u8* p,u64 n){ if(n>48)n=48; char h[200]; u64 m=0; for(u64 i=0;i<n;i++){int r=snprintf(h+m,sizeof h-m,"%02X ",p[i]); if(r<=0||m>sizeof h-4)break; m+=r;} L("  %s[%llu]: %s",tag,(unsigned long long)n,h); }

typedef int(*SockFn)(void* self, void* buf, u64 len, u64* out);

static int state_thunk(void* /*bs*/){ InterlockedIncrement(&g_stateCalls); return 1; }   // slot1: connected

// pre-register a client ssl_stream with the port IT targets (from [bs+0xa8]); connect lazily.
#ifdef _MSC_VER
static void registerSock(u64 cs, u16 port){
    port=g_relayPort;  // both clients use the stall, but each has its own BGS endpoint
    EnterCriticalSection(&g_mapCs);
    bool found=false;
    for(int i=0;i<g_nRelays;i++) if(g_relays[i].cs==cs){ found=true; break; }
    if(!found && g_nRelays<(int)(sizeof g_relays/sizeof g_relays[0])){
        g_relays[g_nRelays].cs=cs; g_relays[g_nRelays].port=port; g_relays[g_nRelays].s=INVALID_SOCKET; g_nRelays++;
    }
    LeaveCriticalSection(&g_mapCs);
}
#endif
// find the relay socket for a client ssl_stream; lazy-connect to 127.0.0.1:<its port>.
static SOCKET getRelay(u64 cs){
    SOCKET out=INVALID_SOCKET;
    EnterCriticalSection(&g_mapCs);
    for(int i=0;i<g_nRelays;i++) if(g_relays[i].cs==cs){
        if(g_relays[i].s==INVALID_SOCKET){
            if(!InterlockedCompareExchange(&g_wsaInit,1,0)){ WSADATA w; WSAStartup(MAKEWORD(2,2),&w); }
            SOCKET s=socket(AF_INET,SOCK_STREAM,IPPROTO_TCP);
            if(s!=INVALID_SOCKET){
                sockaddr_in a; memset(&a,0,sizeof a); a.sin_family=AF_INET; a.sin_port=htons(g_relays[i].port); a.sin_addr.s_addr=htonl(SRV_IP);
                if(connect(s,(sockaddr*)&a,sizeof a)==0){ g_relays[i].s=s;
                    L("*** relay CONNECTED to 127.0.0.1:%u for clientSock=%016llX ***",g_relays[i].port,(unsigned long long)cs); }
                else { L("relay connect() 127.0.0.1:%u failed %d",g_relays[i].port,WSAGetLastError()); closesocket(s); }
            } else L("relay socket() failed %d",WSAGetLastError());
        }
        out=g_relays[i].s; break;
    }
    LeaveCriticalSection(&g_mapCs);
    return out;
}

// send: pipe outbound plaintext to the relay socket
static int send_thunk(void* self, void* buf, u64 len, u64* out){
    LONG n=InterlockedIncrement(&g_send);
    SOCKET r=getRelay((u64)self);
    if(n<=8||(n%500)==0){ L("SEND #%ld self=%016llX len=%llu relay=%lld",n,(unsigned long long)self,(unsigned long long)len,(long long)r);
        if(inHeap((u64)buf)||inImage((u64)buf)) hexlog("send",(const u8*)buf,len); }
    if(r!=INVALID_SOCKET && (inHeap((u64)buf)||inImage((u64)buf))){
        u64 off=0; int guard=0;
        while(off<len && guard++<10000){ int s=send(r,(const char*)buf+off,(int)(len-off),0);
            if(s>0){ off+=s; } else { int e=WSAGetLastError(); if(e==WSAEWOULDBLOCK){ Sleep(0); continue; } L("  send() err %d",e); InterlockedIncrement(&g_relayErr); break; } }
    }
    if(out)*out=len;
    return 0;                                       // report fully sent; TLS never runs
}

// recv: pipe inbound plaintext from the relay socket (short block so request/response lands)
static int recv_thunk(void* self, void* dst, u64 maxlen, u64* out){
    LONG n=InterlockedIncrement(&g_recv);
    SOCKET r=getRelay((u64)self);
    if(r==INVALID_SOCKET){ if(out)*out=0; return 0; }
    fd_set rd; FD_ZERO(&rd); FD_SET(r,&rd); timeval tv; tv.tv_sec=0; tv.tv_usec=0; // non-blocking poll so game thread never stalls
    int sel=select(0,&rd,nullptr,nullptr,&tv);
    if(sel>0 && FD_ISSET(r,&rd)){
        int got=recv(r,(char*)dst,(int)maxlen,0);
        if(got>0){ if(out)*out=got; if(n<=8||(n%500)==0){ L("RECV #%ld self=%016llX got=%d",n,(unsigned long long)self,got); hexlog("recv",(const u8*)dst,got);} return 0; }
        if(got==0){ if(out)*out=0; if(n<=8)L("RECV #%ld server closed",n); return 0; }
        int e=WSAGetLastError(); if(e!=WSAEWOULDBLOCK){ if(n<=8)L("RECV #%ld recv err %d",n,e); }
    }
    if(out)*out=0;
    return 0;                                         // no data yet
}

#ifndef _MSC_VER
static bool stageVts(u64 svt,u64** sockOut,u64** bsOut){
    u64* sockVt=(u64*)VirtualAlloc(NULL,VT_COPY*8,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
    if(!sockVt){L("failed to allocate socket vtable");return false;}
    u64* bsVt=(u64*)VirtualAlloc(NULL,VT_COPY*8,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
    if(!bsVt){VirtualFree(sockVt,0,MEM_RELEASE);L("failed to allocate byte-stream vtable");return false;}
    if(!readLocal((void*)svt,sockVt,VT_COPY*8)||!readLocal((void*)g_bsVA,bsVt,VT_COPY*8)){
        VirtualFree(sockVt,0,MEM_RELEASE);VirtualFree(bsVt,0,MEM_RELEASE);
        L("failed to read complete vtables");return false;
    }
    sockVt[SOCK_RECV_SLOT]=(u64)&recv_thunk;
    sockVt[SOCK_SEND_SLOT]=(u64)&send_thunk;
    bsVt[1]=(u64)&state_thunk;
    MemoryBarrier();
    *sockOut=sockVt;*bsOut=bsVt;return true;
}
#else
static void ensureVts(u64 svt){
    if(g_sockVtHeap) return;
    g_sockVtOrig=svt;
    g_sockVtHeap=(u64*)VirtualAlloc(NULL,VT_COPY*8,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
    for(int i=0;i<VT_COPY;i++) g_sockVtHeap[i]=rd64((void*)(svt+i*8),0);
    g_sockVtHeap[SOCK_RECV_SLOT]=(u64)&recv_thunk;
    g_sockVtHeap[SOCK_SEND_SLOT]=(u64)&send_thunk;
    g_bsVtHeap=(u64*)VirtualAlloc(NULL,VT_COPY*8,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);
    for(int i=0;i<VT_COPY;i++) g_bsVtHeap[i]=rd64((void*)(g_bsVA+i*8),0);
    g_bsVtHeap[1]=(u64)&state_thunk;               // byte-stream slot1 (state) -> 1
    L("built vts: sockHeap=%p (from %llX rva %llX) bsHeap=%p",(void*)g_sockVtHeap,(unsigned long long)svt,(unsigned long long)(svt-g_base),(void*)g_bsVtHeap);
}
#endif

static void scan(){
#ifndef _MSC_VER
    static bool stopped=false;
    if(stopped)return;
#endif
    SYSTEM_INFO si;GetSystemInfo(&si);u64 a=(u64)si.lpMinimumApplicationAddress,mx=(u64)si.lpMaximumApplicationAddress;MEMORY_BASIC_INFORMATION m;
    while(a<mx&&VirtualQuery((void*)a,&m,sizeof m)){
        u64 rb=(u64)m.BaseAddress,rs=m.RegionSize;
        if(m.State==MEM_COMMIT&&m.Type==MEM_PRIVATE&&inHeap(rb)&&(m.Protect&(PAGE_READWRITE|PAGE_EXECUTE_READWRITE))&&!(m.Protect&PAGE_GUARD)&&rs<=0x8000000){
#ifndef _MSC_VER
            static u64 values[8192];
            for(u64 p=rb;p+0xC0<=rb+rs;){
                const u64 count=((rb+rs-0xC0-p)/8+1 < 8192) ? (rb+rs-0xC0-p)/8+1 : 8192;
                const bool chunkRead=readLocal((void*)p,values,(SIZE_T)(count*8));
                for(u64 pageOff=0;pageOff<count;pageOff+=512){
                    const u64 pageCount=(count-pageOff < 512) ? (count-pageOff) : 512;
                    if(!chunkRead && !readLocal((void*)(p+pageOff*8),values+pageOff,(SIZE_T)(pageCount*8)))continue;
                    for(u64 index=pageOff;index<pageOff+pageCount;index++){
                        const u64 cur=p+index*8;
                        const u64 vt=values[index];
#else
            for(u64 p=rb;p+0xC0<=rb+rs;p+=8){
                const u64 cur=p;
                u64 vt;if(!scanRead64((void*)cur,&vt))continue;
#endif
                if(vt!=g_bsVA) continue;                       // only unswapped byte-streams
                u64 bs=cur; u64 sock=rd64((void*)(bs+0x48),0);
                if(!inHeap(sock)) continue;
                u64 svt=rd64((void*)sock,0);
                if(!inImage(svt)) continue;
                if(g_sockVtHeap && svt==(u64)g_sockVtHeap) continue;   // sock already swapped
                if(g_sockVtOrig && svt!=g_sockVtOrig){ continue; }     // different sock class - skip
#ifdef _MSC_VER
                LONG sn=InterlockedIncrement(&g_swaps);
#endif
                u16 port=(u16)(rd32((void*)(bs+0xa8))&0xFFFF);
                char host[80]={0}; u64 hp=rd64((void*)(bs+0x80),0),hl=rd64((void*)(bs+0x88),0);
                const u8* hs=(inHeap(hp)?(const u8*)hp:(const u8*)(bs+0x80));
                for(u64 i=0;i<hl&&i<sizeof(host)-1;i++){
#ifdef _MSC_VER
                    u8 c=hs[i];
#else
                    u8 c;if(!readLocal(hs+i,&c,sizeof c))break;
#endif
                    host[i]=(c>=32&&c<127)?c:'.';}
                u32 st=rd32((void*)(bs+0x20));
#ifdef _MSC_VER
                if(sn<=20 || port!=1119){     // ALWAYS log a non-1119 (e.g. lobby 3724) byte-stream
                    L("BYTE-STREAM bs=%016llX sock=%016llX sockVt(rva %llX) state=%u host='%s' port=%u swaps=%ld",
                      (unsigned long long)bs,(unsigned long long)sock,(unsigned long long)(svt-g_base),st,host,port,sn);
                }
#endif
#ifndef _MSC_VER
                u64* stagedSock=nullptr;u64* stagedBs=nullptr;
                EnterCriticalSection(&g_mapCs);
                bool found=false;
                for(int i=0;i<g_nRelays;i++)if(g_relays[i].cs==sock){found=true;break;}
                bool room=found||g_nRelays<(int)(sizeof g_relays/sizeof g_relays[0]);
                LeaveCriticalSection(&g_mapCs);
                if(!room)continue;
                if(!g_sockVtHeap&&!stageVts(svt,&stagedSock,&stagedBs))continue;
                u64 currentBs=0,currentSock=0,currentSvt=0;
                EnterCriticalSection(&g_mapCs);
                found=false;
                for(int i=0;i<g_nRelays;i++)if(g_relays[i].cs==sock){found=true;break;}
                room=found||g_nRelays<(int)(sizeof g_relays/sizeof g_relays[0]);
                bool valid=room&&scanRead64((void*)bs,&currentBs)&&currentBs==g_bsVA&&
                    scanRead64((void*)(bs+0x48),&currentSock)&&currentSock==sock&&
                    scanRead64((void*)sock,&currentSvt)&&currentSvt==svt;
                if(!valid){
                    LeaveCriticalSection(&g_mapCs);
                    if(stagedSock){VirtualFree(stagedSock,0,MEM_RELEASE);VirtualFree(stagedBs,0,MEM_RELEASE);}
                    continue;
                }
                int addedIndex=-1;
                if(!found){
                    addedIndex=g_nRelays;
                    g_relays[g_nRelays].cs=sock;g_relays[g_nRelays].port=g_relayPort;
                    g_relays[g_nRelays].s=INVALID_SOCKET;g_nRelays++;
                }
                u64* targetSockVt=stagedSock?stagedSock:g_sockVtHeap;
                u64* targetBsVt=stagedBs?stagedBs:g_bsVtHeap;
                LeaveCriticalSection(&g_mapCs);
                const WriteResult sockWrite=scanWrite64((void*)sock,(u64)targetSockVt);
                if(sockWrite==WriteResult::none){
                    if(addedIndex>=0){
                        EnterCriticalSection(&g_mapCs);
                        if(addedIndex==g_nRelays-1 && g_relays[addedIndex].cs==sock && g_relays[addedIndex].s==INVALID_SOCKET)
                            g_nRelays--;
                        LeaveCriticalSection(&g_mapCs);
                    }
                    if(stagedSock){VirtualFree(stagedSock,0,MEM_RELEASE);VirtualFree(stagedBs,0,MEM_RELEASE);}
                    L("socket vptr write failed (0 bytes written); skipping transient candidate");
                    continue;
                }
                if(stagedSock){
                    g_sockVtOrig=svt;g_sockVtHeap=stagedSock;g_bsVtHeap=stagedBs;
                    L("built vts: sockHeap=%p (from %llX rva %llX) bsHeap=%p",
                      (void*)g_sockVtHeap,(unsigned long long)svt,(unsigned long long)(svt-g_base),(void*)g_bsVtHeap);
                }
                if(sockWrite!=WriteResult::ok){
                    L("socket vptr write partially succeeded; stopping scanner without rollback");stopped=true;return;
                }
                const WriteResult bsWrite=scanWrite64((void*)bs,(u64)targetBsVt);
                if(bsWrite!=WriteResult::ok){
                    if(bsWrite==WriteResult::none){
                        L("byte-stream vptr write failed (0 bytes written) after socket swap; leaving socket hooked without rollback");
                        continue;
                    }
                    L("byte-stream vptr write partially succeeded after socket swap; stopping scanner without rollback");stopped=true;return;
                }
                LONG sn=InterlockedIncrement(&g_swaps);
                if(sn<=20 || port!=1119){
                    L("BYTE-STREAM bs=%016llX sock=%016llX sockVt(rva %llX) state=%u host='%s' port=%u swaps=%ld",
                      (unsigned long long)bs,(unsigned long long)sock,(unsigned long long)(svt-g_base),st,host,port,sn);
                }
#else
                registerSock((u64)sock, port);
                ensureVts(svt);
                scanWrite64((void*)sock,(u64)g_sockVtHeap);
                scanWrite64((void*)bs,(u64)g_bsVtHeap);
#endif
#ifndef _MSC_VER
                    }
                }
                p+=count*8;
            }
#else
            }
#endif
        }
        a=rb+rs;
    }
}
static const char* installStateName(gallery_roster::Install s) {
    switch (s) {
        case gallery_roster::Install::installed: return "installed";
        case gallery_roster::Install::indeterminate: return "indeterminate";
        case gallery_roster::Install::failed: return "failed";
        default: return "waiting";
    }
}

static void logPatchOutcome(const char* label, const gallery_patch::PatchOutcome& o) {
    L("[gallery] %s: rwx=%d(err=%lu) xwc_try=%d xwc=%d(err=%lu) prev=0x%lx unexp_prev=%d cas=%d flush=%d(err=%lu) restore=%d(err=%lu)",
      label, o.rwx_ok ? 1 : 0, (unsigned long)o.rwx_err,
      o.xwc_attempted ? 1 : 0, o.xwc_ok ? 1 : 0, (unsigned long)o.xwc_err,
      (unsigned long)o.previous_prot, o.unexpected_prev ? 1 : 0,
      o.applied ? 1 : 0, o.flush_ok ? 1 : 0, (unsigned long)o.flush_err,
      o.restore_ok ? 1 : 0, (unsigned long)o.restore_err);
}

static DWORD WINAPI worker(LPVOID){
    InitializeCriticalSection(&g_cs);InitializeCriticalSection(&g_mapCs);
    char portText[6] = {};
    const DWORD portLength = GetEnvironmentVariableA("ORPHEUS_RELAY_RPC_PORT", portText, sizeof portText);
    if (portLength > 0 && portLength < sizeof portText) {
        char* end = nullptr;
        const auto port = std::strtoul(portText, &end, 10);
        if (*end == '\0' && port > 0 && port <= 65535) g_relayPort = static_cast<u16>(port);
    }
    wchar_t modulePath[32768] = {};
    DWORD pathLength = GetModuleFileNameW(g_module, modulePath, 32768);
    if (pathLength > 0 && pathLength < 32768) {
        std::wstring directory(modulePath, pathLength);
        const auto slash = directory.find_last_of(L"\\/");
        if (slash != std::wstring::npos) {
            directory = directory.substr(0, slash) + L"\\log";
            CreateDirectoryW(directory.c_str(), nullptr);
            const std::wstring logPath = directory + (g_relayPort == DEFAULT_RELAY_PORT
                ? L"\\wfd.log" : L"\\wfd-" + std::to_wstring(g_relayPort) + L".log");
            g_log = _wfopen(logPath.c_str(), L"a");
        }
    }
    HMODULE ntdll=GetModuleHandleW(L"ntdll.dll");
    g_isWine=(ntdll!=nullptr&&GetProcAddress(ntdll,"wine_get_version")!=nullptr);
    g_base=(u64)GetModuleHandleW(L"Overwatch.exe");if(!g_base)g_base=(u64)GetModuleHandleW(NULL);
    IMAGE_DOS_HEADER* dos=(IMAGE_DOS_HEADER*)g_base;IMAGE_NT_HEADERS* nt=(IMAGE_NT_HEADERS*)(g_base+dos->e_lfanew);g_imgHi=g_base+nt->OptionalHeader.SizeOfImage;
    g_bsVA=g_base+BS_VT;
    L("==== owwfd_relay pid=%lu (plaintext pipe -> 127.0.0.1:%u) base=%016llX bsVt=%016llX imageSize=%llX wine=%d ====",GetCurrentProcessId(),g_relayPort,(unsigned long long)g_base,(unsigned long long)g_bsVA,(unsigned long long)(g_imgHi-g_base),g_isWine?1:0);
    bool galleryReadyToInstall = true;
    {
        wchar_t mtxName[64] = {};
        swprintf(mtxName, 64, L"Local\\OrpheusGalleryInstaller_%lu", (unsigned long)GetCurrentProcessId());
        g_galleryOwnerMutex = CreateMutexW(nullptr, FALSE, mtxName);
        const DWORD mtxErr = GetLastError();
        if (!g_galleryOwnerMutex || mtxErr == ERROR_ALREADY_EXISTS) {
            L("[gallery] single-installer ownership denied (handle=%p err=%lu); skipping gallery hooks",
              (void*)g_galleryOwnerMutex, (unsigned long)mtxErr);
            galleryReadyToInstall = false;
        } else {
            HMODULE pinned = nullptr;
            const bool pinned_ok = GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                reinterpret_cast<LPCWSTR>(&worker), &pinned) != FALSE;
            if (!pinned_ok) {
                L("[gallery] module pin failed (err=%lu); skipping gallery hooks", (unsigned long)GetLastError());
                galleryReadyToInstall = false;
            } else {
                L("[gallery] module pinned and single-installer mutex acquired");
            }
        }
    }

    auto gallery = galleryReadyToInstall ? gallery_roster::Install::waiting : gallery_roster::Install::failed;
    auto preview = galleryReadyToInstall ? gallery_roster::Install::waiting : gallery_roster::Install::failed;
    for (int loop = 0;; ++loop) {
        if (preview == gallery_roster::Install::waiting && loop % 20 == 0) {
            const auto result = gallery_preview::install(g_base, g_imgHi, g_isWine);
            preview = result.state;
            if (preview != gallery_roster::Install::waiting) {
                L("[gallery] NPC preview resources %s: stage=%s error=%lu",
                  installStateName(preview), result.stage, (unsigned long)result.error);
                if (result.has_primary) logPatchOutcome("preview.ctor", result.primary);
                if (result.has_secondary) logPatchOutcome("preview.expr", result.secondary);
            }
        }
        if (gallery == gallery_roster::Install::waiting &&
            preview == gallery_roster::Install::installed && loop % 20 == 0) {
            const auto result = gallery_roster::install(g_base, g_imgHi, g_isWine);
            gallery = result.state;
            if (gallery != gallery_roster::Install::waiting) {
                L("[gallery] NPC roster extension %s: stage=%s error=%lu",
                  installStateName(gallery), result.stage, (unsigned long)result.error);
                if (result.has_primary) logPatchOutcome("roster.branch", result.primary);
            }
        }
        scan();
        if (loop % 80 == 0)
            L("[poll] loop=%d swaps=%ld send=%ld recv=%ld stateCalls=%ld relays=%d err=%ld",
              loop,g_swaps,g_send,g_recv,g_stateCalls,g_nRelays,g_relayErr);
        Sleep(8);
    }
    return 0;
}
BOOL WINAPI DllMain(HINSTANCE h,DWORD reason,LPVOID){if(reason==DLL_PROCESS_ATTACH){g_module=h;DisableThreadLibraryCalls(h);HANDLE t=CreateThread(nullptr,0,worker,nullptr,0,nullptr);if(t)CloseHandle(t);}return TRUE;}
