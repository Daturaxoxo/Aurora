[Everlight]
Schema = 4
Folder = AuroraMods
Debug  = true
Method = sigbypass

[Target:SP]
Exe     = SilverPalaceClient-Win64-Shipping.exe
Method  = sigbypass
Type    = overwrite
Pattern = 40 55 53 56 57 41 56 41 57 48 8D 6C 24 D1 48 81 EC 88 00 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 45 17 83 39 00
Offset  = 0x0
Bytes   = B0 01 C3

[Target:SP_IOStore]
Exe     = SilverPalaceClient-Win64-Shipping.exe
Method  = sigbypass
Type    = nop
Pattern = 49 8B 07 48 3B 85 A0 06 00 00 75 79 49 8B 47 08 48 3B 85 A8 06 00 00 75 6C 41 8B 47 10 3B 85 B0 06 00 00 75 60
Offset  = 0xA
Bytes   = 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90

[Target:SP_PakScan]
Exe     = SilverPalaceClient-Win64-Shipping.exe
Method  = sigbypass
Type    = hide_pak_scan
Pattern = 48 8B 43 20 4C 8D 4C 24 20 48 85 C0 4C 8D 44 24 30 48 8D 54 24 40 48 8B CD 40 0F 95 C7 48 03 F8 48 89 7B 20 E8 ?? ?? ?? ?? 48 8B D0 48 8B CE E8 ?? ?? ?? ?? 8B 7C 24 48 48 8B 5C 24 40 85 FF 74 1B 48 8B 0B 48 85 C9 74 05 E8 ?? ?? ?? ?? 48 83 C3 10 83 EF 01 75 EA
Offset  = 0x24