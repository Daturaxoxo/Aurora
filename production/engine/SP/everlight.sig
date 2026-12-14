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
