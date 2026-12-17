// xinput-test: what a Windows game sees of the controller. Polls XInput (the API nearly every
// PC game uses for pads) and prints every change, so tools/stage4/input-test.sh can compare it
// with the events injected on the Android side:
//
//   Android pad -> app-shell -> input ring -> display-core hub -> /run/svbox/gamepad.sock ->
//   preload shim (/dev/input/event0, an Xbox 360 pad) -> winebus (evdev) -> XInput -> the game
//
//   xinput-test.exe [seconds]        default 20
//
// x86_64 Windows, built with llvm-mingw by tools/stage4/dx12/build.sh.
#include <windows.h>

#include <stdio.h>
#include <stdlib.h>
#include <xinput.h>

int main(int argc, char** argv) {
    int seconds = argc > 1 ? atoi(argv[1]) : 20;
    XINPUT_STATE last[4];
    int connected[4] = {0, 0, 0, 0};
    int changes = 0;
    ZeroMemory(last, sizeof last);
    DWORD end = GetTickCount() + (DWORD)seconds * 1000;
    printf("xinput: polling 4 slots for %d s\n", seconds);
    fflush(stdout);
    while ((int)(end - GetTickCount()) > 0) {
        for (DWORD slot = 0; slot < 4; slot++) {
            XINPUT_STATE state;
            ZeroMemory(&state, sizeof state);
            DWORD rc = XInputGetState(slot, &state);
            if ((rc == ERROR_SUCCESS) != connected[slot]) {
                connected[slot] = rc == ERROR_SUCCESS;
                printf("xinput: slot %lu %s\n", slot, connected[slot] ? "connected" : "disconnected");
                if (connected[slot]) {
                    XINPUT_CAPABILITIES caps;
                    if (XInputGetCapabilities(slot, 0, &caps) == ERROR_SUCCESS)
                        printf("xinput: slot %lu type %u subtype %u buttons 0x%04x\n", slot, caps.Type, caps.SubType, caps.Gamepad.wButtons);
                }
                fflush(stdout);
            }
            if (rc != ERROR_SUCCESS) continue;
            const XINPUT_GAMEPAD* now = &state.Gamepad;
            const XINPUT_GAMEPAD* was = &last[slot].Gamepad;
            if (now->wButtons != was->wButtons) {
                printf("xinput: buttons 0x%04x\n", now->wButtons);
                changes++;
            }
            if (now->bLeftTrigger != was->bLeftTrigger || now->bRightTrigger != was->bRightTrigger) {
                printf("xinput: triggers %u %u\n", now->bLeftTrigger, now->bRightTrigger);
                changes++;
            }
            if (now->sThumbLX != was->sThumbLX || now->sThumbLY != was->sThumbLY || now->sThumbRX != was->sThumbRX || now->sThumbRY != was->sThumbRY) {
                printf("xinput: sticks %d %d %d %d\n", now->sThumbLX, now->sThumbLY, now->sThumbRX, now->sThumbRY);
                changes++;
            }
            last[slot] = state;
            fflush(stdout);
        }
        Sleep(2);
    }
    printf("xinput: done, %d state changes\n", changes);
    return 0;
}
