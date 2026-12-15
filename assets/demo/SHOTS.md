# Recording the English demos

Aim for less than 30 seconds total and under 8 MB per GIF. The original recordings used Android 15, Shizuku, a development Mac app and a separate demo hub. Disable the emulator’s own clipboard sharing before testing.

## Before recording

Use a Focus mode that allows LiteBridge notifications on the Mac. Hide personal menu bar items. Press Command-Shift-5 to record the browser and notification area. On Android, raise brightness, silence unrelated alerts and use the built-in silent screen recorder. Changing USB debugging settings can interrupt Shizuku. Test notification visibility first because Android 15 can hide codes during recording. KeyCastr can show Mac keystrokes.

## Shots

Record both screens with two seconds of spare footage at each end.

1. **Verification code, 9 seconds.** Open `assets/demo/otp-form.html` on the Mac. Send a test message such as “Your verification code is 482910” from a spare phone. Use a fictional sender with more than eight digits on the emulator. Wait for the copy notification, paste into the form and click Verify. Hold the result for a second.
2. **Optional phone control, 10 seconds.** Start on the home screen. Press Control-Option-Command-L, open a note and type “Hello from my Mac”. Test the keyboard language key. Use Control-H to go home and the same control shortcut to return. Record just the phone if preferred.
3. **Clipboard, 8 seconds.** Copy “Copied on the Mac, pasted on the phone” from Notes. Long-press and paste on the phone. With Shizuku running, copy a different word back to the Mac.

## Export

Keep originals outside the repository. Check the start times in QuickTime. Use solid masks in source pixels (x:y:width:height) for private details.

```sh
assets/demo/make-gif.sh \
  --mac ~/Desktop/otp-mac.mov --mac-start 2.0 \
  --phone ~/Desktop/otp-phone.mp4 --phone-start 3.4 \
  --duration 9 --mask-phone 0:0:1080:120 \
  --out assets/demo-otp.gif

```

The default output is 540 pixels high at 12 fps with a 10-second limit. The script uses gifski when available or an ffmpeg palette otherwise. Review the entire result for names, addresses, phone numbers, real codes and unrelated notifications before sharing.
