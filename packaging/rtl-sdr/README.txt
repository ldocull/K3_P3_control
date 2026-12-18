rtl-sdr folder: rtl_tcp for the Radio_Head RTL-SDR panadapter
=========================================================

Radio_Head starts rtl_tcp.exe from this folder by itself when you choose
Panadapter: RTL-SDR in Setup (K3 IF out, or an IF tap on the FT-891), and closes it
when the panadapter stops.
Keep this folder beside Radio_Head.exe.

FIRST TIME WITH A DONGLE (once per PC, per dongle)
  The dongle needs the WinUSB driver. Install it with Zadig (https://zadig.akeo.ie):
  plug the dongle in, run Zadig, choose Options > List All Devices, pick
  "Bulk-In, Interface (Interface 0)", make sure the driver on the right is WinUSB,
  and click Replace Driver (or Install Driver).

KEEP THE BIAS TEE OFF
  An RTL-SDR Blog V3 can put 4.5 V DC on its antenna jack. Connected to the K3's
  IF OUT or an IF tap, that DC would go into the radio. Radio_Head always turns the bias tee off when
  it connects.

WHAT IS IN THIS FOLDER
  rtl_tcp.exe, rtlsdr.dll
      From the RTL-SDR Blog drivers, release V1.4.1 (Windows x64), unchanged:
      https://github.com/rtlsdrblog/rtl-sdr-blog/releases/tag/V1.4.1
      Source code: https://github.com/rtlsdrblog/rtl-sdr-blog/tree/V1.4.1
      Licence: GNU General Public License version 2 (COPYING-rtl-sdr.txt).

  rtlsdr.dll includes libusb:
      https://github.com/libusb/libusb
      Licence: GNU Lesser General Public License version 2.1 (COPYING-libusb.txt).

  These programs are separate from Radio_Head, which talks to rtl_tcp over a local
  network connection. They are included unchanged for convenience; their source is
  at the links above.
