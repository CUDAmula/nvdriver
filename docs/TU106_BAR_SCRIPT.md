# Exact TU106 BAR script profile

`preserve_tu106_bar1=1` opts into one R620.85.02 RAM VBIOS override.
Default is off. It accepts only TU106 10de:1f42 / 1043:871d revision a1,
an admitted 8 GiB BAR1 with override bits b80, and the exact captured 1 MiB
ROM SHA256 `1702a927f582f4694a6af0015204305a702c2d2592206707c3b7e22b75a24e3a`.
The actual `.fwimage` must hash to
`b5c592fb34bb97ee46f1350c70fa9771bf3fa5c72835f0b41f560c2b8ee6d890`.
The Linux SHA256 library must be reachable; absence refuses the opted-in boot.

The ROM's BIT I PCIe script contains `7a 00088610 00001001` at d843.
Its full-write opcode clears the prepared size override. The exact firmware's
`romOverride00` consumer accepts a binary entry with version 90064300, OEM 79,
offset d848, count 4 and value 1b81. This preserves the script's link bits and
all other script instructions. The host does not modify its cached ROM or EEPROM.
The firmware applies the entry to its own RAM copy and reparses its BIT data.

The reviewed consumer lacks length/span checks, so the driver exposes no generic
patch interface. Its private typed plan permits only this exact 14-byte entry.
It rejects a wrong profile, digest, original opcode/value, incomplete admission,
or unverified firmware before sending an override. Non-target GPUs and opt-out
retain their existing registry stream. The legacy packed R580 path is unchanged.

Firmware binary-registry storage may fail without failing GMC initialization.
An entry being encoded is therefore not proof it was stored, applied, or executed.
The existing final BAR admission and live-owner quarantine remain mandatory.
This candidate has no hardware acceptance, physical P2P proof or serving bypass.

`tools/verify_bar_script.py` uses private saved ROM/image/snapshot inputs and
OpenSSL for independent CPU digests, extracts the actual native preparation
methods, and tests exact output and refusals. Core tests separately check policy,
encoding, short output and duplicate-key rejection. Full offline/module hardening
validation remains required before a coordinated cold activation.
