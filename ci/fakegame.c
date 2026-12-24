// Stand-in for a Windows game: a fullscreen window playing a 440 Hz tone.
#include <windows.h>
#include <math.h>
#include <string.h>
#define RATE 48000
static unsigned char wav[44 + RATE * 2];
static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM a, LPARAM b) {
    if (m == WM_DESTROY) PostQuitMessage(0);
    return DefWindowProcA(w, m, a, b);
}
int WINAPI WinMain(HINSTANCE instance, HINSTANCE previous, LPSTR arguments, int show) {
    DWORD header[11] = {0x46464952, 36 + RATE * 2, 0x45564157, 0x20746d66, 16, 0x00010001,
                        RATE, RATE * 2, 0x00100002, 0x61746164, RATE * 2};
    memcpy(wav, header, 44);
    for (int i = 0; i < RATE; i++)
        ((short *)(wav + 44))[i] = (short)(8000 * sin(6.283185307 * 440 * i / RATE));
    WNDCLASSA c = {0};
    c.lpfnWndProc = proc; c.hInstance = instance; c.lpszClassName = "fakegame";
    c.hbrBackground = CreateSolidBrush(RGB(30, 90, 60));
    RegisterClassA(&c);
    CreateWindowExA(0, "fakegame", "Fake Game", WS_POPUP | WS_VISIBLE, 0, 0,
                    GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), 0, 0, instance, 0);
    PlaySoundA((char *)wav, 0, SND_MEMORY | SND_ASYNC | SND_LOOP);
    MSG m;
    while (GetMessageA(&m, 0, 0, 0) > 0) { TranslateMessage(&m); DispatchMessageA(&m); }
    return 0;
}
