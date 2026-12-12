; pods, assembly edition.
;
; The same idea as the real pods with everything optional taken away:
;
;   an earbud by the clock      bright when Bluetooth headphones are connected, dim when not
;   left-click                  connect them, or disconnect them
;   right-click                 quit
;
; It acts on every pair of Bluetooth headphones Windows knows, and looks once a second to see
; whether they are connected. Build it with build-smaller.cmd.

option casemap:none

extern CoInitializeEx:proc, CoCreateInstance:proc, CoTaskMemFree:proc
extern RegisterClassW:proc, CreateWindowExW:proc, DefWindowProcW:proc
extern GetMessageW:proc, DispatchMessageW:proc, SetTimer:proc, CreateIcon:proc
extern Shell_NotifyIconW:proc, StrStrIW:proc, ExitProcess:proc
extern __ImageBase:byte

WM_TIMER        equ 113h
WM_LBUTTONUP    equ 202h
WM_RBUTTONUP    equ 205h
CLICKED         equ 8001h       ; our own message: the mouse did something to the icon
ANYWHERE        equ 17h         ; let Windows run an object wherever it lives

; Where each function sits in an object's list of functions.
RELEASE         equ 10h         ; every object
ENDPOINTS       equ 18h         ; the audio system: list the endpoints
DEVICE          equ 28h         ; the audio system: find a device by its id
COUNT           equ 18h         ; a list of endpoints: how many
ITEM            equ 20h         ; a list of endpoints: one of them
OPEN            equ 18h         ; an endpoint or device: open one of its abilities
STATE           equ 30h         ; an endpoint: is it active?
CONNECTOR       equ 20h         ; an endpoint's wiring: one of its connectors, by number
CONNECTED_TO    equ 50h         ; a connector: the id of the device on the other end
ASK             equ 18h         ; a driver: make a request of it

.const

; The names Windows knows these things by.
audio_system    dd 0BCDE0395h
                dw 0E52Fh, 467Ch
                db 8Eh, 3Dh, 0C4h, 57h, 92h, 91h, 69h, 2Eh
its_interface   dd 0A95664D2h
                dw 9614h, 4F35h
                db 0A7h, 46h, 0DEh, 8Dh, 0B6h, 36h, 17h, 0E6h
wiring          dd 2A07407Eh
                dw 6497h, 4A18h
                db 97h, 87h, 32h, 0F7h, 9Bh, 0D0h, 0D9h, 8Fh
driver_control  dd 28F54685h
                dw 06FDh, 11D2h
                db 0B2h, 7Ah, 00h, 0A0h, 0C9h, 22h, 31h, 96h

class_name      dw 'p','o','d','s',4 dup (0)
bluetooth       dw '\','\','?','\','b','t','h',0     ; how the id of every Bluetooth audio driver begins

; The earbud, 32 dots wide and 32 tall.
earbud label dword
        dd 00000000000000000000000000000000b
        dd 00000000000000000000000000000000b
        dd 00000000000000000000000000000000b
        dd 00000000000011111000000000000000b
        dd 00000000001111111110000000000000b
        dd 00000000011111111111000000000000b
        dd 00000000111111111111000000000000b
        dd 00000000111111111111100000000000b
        dd 00000001111111111111100000000000b
        dd 00000001111111111111110000000000b
        dd 00000001111111111111110000000000b
        dd 00000001111111111111110000000000b
        dd 00000001111111111111110000000000b
        dd 00000000111111111111110000000000b
        dd 00000000111111111111110000000000b
        dd 00000000011111111111110000000000b
        dd 00000000000111111111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000001111110000000000b
        dd 00000000000000000111100000000000b
        dd 00000000000000000000000000000000b
        dd 00000000000000000000000000000000b
        dd 00000000000000000000000000000000b

.data

; How to make the hidden window that hears about clicks on the icon.
window_class    dd 0, 0
                dq on_message
                dd 0, 0
                dq __ImageBase
                dq 0, 0, 0, 0
                dq class_name

; A request to a Bluetooth audio driver: 0 asks it to connect, 1 to disconnect.
request         dd 7FA06C40h
                dw 0B8F6h, 4C7Eh
                db 85h, 56h, 0E8h, 0C3h, 3Ah, 12h, 0E5h, 4Dh
request_kind    dd 0
                dd 1

; The form Windows wants filled in for the icon.
tray            dd 976, 0
tray_window     dq 0
                dd 1, 7             ; our only icon; it has a message, a picture and a tooltip
                dd CLICKED, 0
tray_icon       dq 0
                dw 'p','o','d','s',4 dup (0)
                db 920 dup (0)
tray_action     dd 0                ; 0 adds the icon, 1 changes it, 2 removes it

connected       dd 0
bright          dq 0                ; the icon for connected
dim             dq 0                ; the icon for not connected

; Things borrowed from Windows while looking, each given back afterwards.
enumerator      dq 0
endpoints       dq 0
endpoint        dq 0
topology        dq 0
connector       dq 0
driver_id       dq 0
driver          dq 0
control         dq 0
count           dd 0
which           dd 0                ; which connector we are on
state           dd 0
returned        dd 0

.data?
message         db 48 dup (?)
pixels          dd 1024 dup (?)
no_mask         db 128 dup (?)

.code

start proc
        sub     rsp, 68h                        ; room for the arguments of every call below

        xor     ecx, ecx
        xor     edx, edx
        call    CoInitializeEx

        lea     rcx, window_class
        call    RegisterClassW

        xor     ecx, ecx                        ; a window with no style, no title, no size:
        lea     rdx, class_name                 ; it is never shown
        xor     r8d, r8d
        xor     r9d, r9d
        xor     eax, eax
        mov     [rsp+20h], rax
        mov     [rsp+28h], rax
        mov     [rsp+30h], rax
        mov     [rsp+38h], rax
        mov     [rsp+40h], rax
        mov     [rsp+48h], rax
        lea     rax, __ImageBase
        mov     [rsp+50h], rax
        and     qword ptr [rsp+58h], 0
        call    CreateWindowExW
        mov     tray_window, rax

        mov     ebx, 0FFFFFFFFh                 ; solid white
        call    make_icon
        mov     bright, rax
        mov     ebx, 60FFFFFFh                  ; white you can see through
        call    make_icon
        mov     dim, rax

        mov     rcx, tray_window                ; look again every second
        mov     edx, 1
        mov     r8d, 1000
        xor     r9d, r9d
        call    SetTimer

        or      ecx, -1
        call    look

next_message:
        lea     rcx, message
        xor     edx, edx
        xor     r8d, r8d
        xor     r9d, r9d
        call    GetMessageW
        test    eax, eax
        jle     quit
        lea     rcx, message
        call    DispatchMessageW
        jmp     next_message
quit:
        xor     ecx, ecx
        call    ExitProcess
start endp

; Paints the earbud in the colour in ebx and makes an icon of it. The icon comes back in rax.
make_icon proc
        push    rsi
        push    rdi
        sub     rsp, 48h

        lea     rsi, earbud
        lea     rdi, pixels
        mov     edx, 32
next_row:
        mov     r8d, [rsi]                      ; one row of the earbud: 32 dots, on or off
        add     rsi, 4
        mov     ecx, 32
next_dot:
        add     r8d, r8d                        ; push the leftmost dot out of the row
        sbb     eax, eax                        ; all ones if it was on, zero if it was off
        and     eax, ebx                        ; the colour if it was on, nothing if it was off
        stosd
        loop    next_dot
        dec     edx
        jnz     next_row

        lea     rcx, __ImageBase
        mov     edx, 32                         ; 32 wide
        mov     r8d, 32                         ; 32 tall
        mov     r9d, 1
        mov     dword ptr [rsp+20h], 32         ; 32 bits of colour per dot
        lea     rax, no_mask
        mov     [rsp+28h], rax
        lea     rax, pixels
        mov     [rsp+30h], rax
        call    CreateIcon

        add     rsp, 48h
        pop     rdi
        pop     rsi
        ret
make_icon endp

; Windows calls this with every message for the hidden window.
; rcx = the window, edx = the message, r9 = for a click, which mouse button
on_message proc
        cmp     edx, WM_TIMER
        je      second_passed
        cmp     edx, CLICKED
        jne     not_ours
        cmp     r9d, WM_LBUTTONUP
        je      left_click
        cmp     r9d, WM_RBUTTONUP
        je      right_click
not_ours:
        jmp     DefWindowProcW

second_passed:
        or      ecx, -1                         ; just look
        jmp     go
left_click:
        mov     ecx, connected                  ; connected (1) happens to be the request to
go:                                             ; disconnect (1), and the other way round
        sub     rsp, 28h
        call    look
        add     rsp, 28h
        xor     eax, eax
        ret

right_click:
        sub     rsp, 28h
        mov     ecx, 2                          ; take the icon away
        lea     rdx, tray
        call    Shell_NotifyIconW
        xor     ecx, ecx
        call    ExitProcess
on_message endp

; Looks at every pair of Bluetooth headphones, and shows on the icon whether any is connected.
; ecx = a request to make of each on the way past: 0 connect, 1 disconnect, -1 nothing
look proc
        push    rbx
        push    rsi
        push    rdi
        sub     rsp, 40h
        mov     esi, ecx                        ; esi = the request
        xor     edi, edi                        ; edi = 1 once a connected pair is found

        lea     rcx, audio_system               ; ask Windows for its audio system
        xor     edx, edx
        mov     r8d, ANYWHERE
        lea     r9, its_interface
        lea     rax, enumerator
        mov     [rsp+20h], rax
        call    CoCreateInstance
        test    eax, eax
        jnz     finished

        mov     rcx, enumerator                 ; list everything that can play sound,
        xor     edx, edx                        ; whether or not it is plugged in
        mov     r8d, 0Fh
        lea     r9, endpoints
        mov     rax, [rcx]
        call    qword ptr [rax+ENDPOINTS]
        test    eax, eax
        jnz     finished

        mov     rcx, endpoints
        lea     rdx, count
        mov     rax, [rcx]
        call    qword ptr [rax+COUNT]

        xor     ebx, ebx                        ; ebx = which endpoint we are on
next_endpoint:
        cmp     ebx, count
        jae     finished

        mov     rcx, endpoints
        mov     edx, ebx
        lea     r8, endpoint
        mov     rax, [rcx]
        call    qword ptr [rax+ITEM]
        test    eax, eax
        jnz     give_back

        mov     rcx, endpoint                   ; follow the endpoint's wiring to the device
        lea     rdx, wiring                     ; that drives it
        mov     r8d, ANYWHERE
        xor     r9d, r9d
        lea     rax, topology
        mov     [rsp+20h], rax
        mov     rax, [rcx]
        call    qword ptr [rax+OPEN]
        test    eax, eax
        jnz     give_back

        and     which, 0                        ; try each of its connectors in turn
next_connector:
        mov     rcx, topology
        mov     edx, which
        lea     r8, connector
        mov     rax, [rcx]
        call    qword ptr [rax+CONNECTOR]
        test    eax, eax
        jnz     give_back                       ; no connectors left: it isn't Bluetooth

        mov     rcx, connector
        lea     rdx, driver_id
        mov     rax, [rcx]
        call    qword ptr [rax+CONNECTED_TO]
        test    eax, eax
        jnz     not_this_one

        mov     rcx, driver_id                  ; is the device on the other end a Bluetooth one?
        lea     rdx, bluetooth
        call    StrStrIW
        test    rax, rax
        jnz     is_bluetooth

not_this_one:
        mov     rcx, driver_id
        call    CoTaskMemFree
        and     driver_id, 0
        lea     rcx, connector
        call    release
        inc     which
        jmp     next_connector

is_bluetooth:
        mov     rcx, endpoint                   ; is it connected?
        lea     rdx, state
        mov     rax, [rcx]
        call    qword ptr [rax+STATE]
        cmp     state, 1
        jne     not_connected
        mov     edi, 1
not_connected:

        test    esi, esi                        ; is there a request to make?
        js      give_back

        mov     rcx, enumerator                 ; there is: find the driver and ask it
        mov     rdx, driver_id
        lea     r8, driver
        mov     rax, [rcx]
        call    qword ptr [rax+DEVICE]
        test    eax, eax
        jnz     give_back

        mov     rcx, driver
        lea     rdx, driver_control
        mov     r8d, ANYWHERE
        xor     r9d, r9d
        lea     rax, control
        mov     [rsp+20h], rax
        mov     rax, [rcx]
        call    qword ptr [rax+OPEN]
        test    eax, eax
        jnz     give_back

        mov     request_kind, esi
        mov     rcx, control
        lea     rdx, request
        mov     r8d, 24
        xor     r9d, r9d
        and     qword ptr [rsp+20h], 0
        lea     rax, returned
        mov     [rsp+28h], rax
        mov     rax, [rcx]
        call    qword ptr [rax+ASK]

give_back:
        mov     rcx, driver_id
        call    CoTaskMemFree
        and     driver_id, 0
        lea     rcx, control
        call    release
        lea     rcx, driver
        call    release
        lea     rcx, connector
        call    release
        lea     rcx, topology
        call    release
        lea     rcx, endpoint
        call    release
        inc     ebx
        jmp     next_endpoint

finished:
        lea     rcx, endpoints
        call    release
        lea     rcx, enumerator
        call    release

        mov     connected, edi                  ; show the answer on the icon
        mov     rax, dim
        test    edi, edi
        jz      show
        mov     rax, bright
show:
        mov     tray_icon, rax
        mov     ecx, tray_action
        lea     rdx, tray
        call    Shell_NotifyIconW
        mov     tray_action, 1                  ; from now on, change the icon rather than add it

        add     rsp, 40h
        pop     rdi
        pop     rsi
        pop     rbx
        ret
look endp

; Gives back something borrowed from Windows. rcx = where its address is kept
release proc
        mov     rax, [rcx]
        test    rax, rax
        jz      nothing_borrowed
        and     qword ptr [rcx], 0
        sub     rsp, 28h
        mov     rcx, rax
        mov     rax, [rcx]
        call    qword ptr [rax+RELEASE]
        add     rsp, 28h
nothing_borrowed:
        ret
release endp

end
