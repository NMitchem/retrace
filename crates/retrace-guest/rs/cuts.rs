// A dynamically-linked program whose failing assert is on a number that an instruction on the way only handed on in part, or that was changed above the bytes which hold
// it: a cast, a mask, a member of a struct that is returned in a register. It is built both ways. A comment at a line's end is its name in tests/fields_e2e.rs.
//
//   cuts short    13395, the lower two bytes (SHORT) of the product 210003 (FILL), in a u64
//   cuts masked   52, the last byte (MASKED) of the product 2100, by a mask
//   cuts flipped  52, which is 4148 but for a bit (FLIPPED)
//   cuts cleared  the same by a mask (CLEARED)
//   cuts minus    4148 less 4096 (MINUS)
//   cuts pack     the lower half (PACK) of a product (MADE), as the first member of a struct that is returned in a register
//   cuts packhi   the same, as the second (PACKHI)
//   cuts parts    the lower two bytes (PARTS), as the first of three members
//   cuts sethi    the first member of a struct (BOTH), of which another function then set the second (SETHI)
//   cuts over     the lower two bytes of a product, of which the two above them were replaced (OVER)
//   cuts keep8    the last byte of a product, by a store of one byte (KEEP8)
//   cuts sum8     a sum of two bytes that is more than a byte holds (SUM8)
//   cuts divu     3000000000 divided by 7 (DIVU)
//   cuts divi     -1294967296 divided by -7 (DIVI)
//   cuts sum      -1294967296 and 2000000000, of which neither a type nor the instruction says that they have a sign (SUM)
//   cuts turned   300, of four bytes in the order of the network (TURNED)
//   cuts next     one more (NEXT) than such a number
//   cuts loaded   the last byte of a product, by a load of one byte (LOADED), or in the debug build by the store of what a load of all of it returned (READ)
//   cuts loadover the same byte, of a number that was read (LOADOVER) and kept over a print (LOADPAUSE)
//   cuts loadall  the same byte, of a number that was read on one line (LOADALL) and cut on the next (LOADPART)
//   cuts written  the first member of `pack` as text
//   cuts byte     the last byte (BYTE) of a product of four bytes (TIMES)
//   cuts fourtimes  42, one of four equal bytes of a word that one product made (FOURTIMES)
//   cuts tenthof  70, a tenth (TENTHOF) of 700, which optimised code has from a product by 0xcccccccd
//   cuts apart    5, how many elements of twelve bytes (APART) lie between two addresses: a product by 0xaaaaaaaaaaaaaaab, optimised
//   cuts signed   the lower half of 8589934585, which is -7, with its sign in 8 bytes (SIGNED)
//   cuts bumped   the first of two numbers in one word, of which the word was counted up (BUMP) before it was taken out (FIRST)
//   cuts upper    8, a product (TIMES) without its last byte (UPPER)
//   cuts shard    5164, the lowest two bytes of the upper half (SHARD) of a u64, 70700; shardput 44, the lowest byte of that, stored in a member (SHARDPUT); shardlet the same, stored on the next line (SHARDLET)
//   cuts givenhigh 133, the second byte (GIVENHIGH) of 34065, a product (TIMES) that was read before the call; givenport the same of a port that was parsed from a text (PORTHIGH)
//   cuts top      747, the upper two bytes (TOP) of a product
//   cuts second   the second member (SECOND) of a struct that is returned in a register (BOTH)
//   cuts evened   a difference (LESS) without its two lowest bits (EVENED)
//   cuts evenlow  the same (EVENLOW) of the first of two numbers in a register
//   cuts amid     201, stored in 8 bytes (CODE) of which the ones above it were then written by themselves (REST), and moved as one word
//   cuts odd      8, the upper part (UPPER) of 2101, which is 2100 with its lowest bit set (ODD): nothing says that it was one number
//   cuts cast     223695, the lower half (CAST) of a product, in a u64
//   cuts wide     298 (WIDE), the first of two numbers in a register, as text
//   cuts argb     2100 (TIMES), put below another byte (ARGB) and taken out by a mask (RGB), as text
//   cuts length   300, the last three of four bytes in the order of the network (LENGTH), as text
//   cuts total    156, the sum (TOTAL) of an array in the code
//   cuts cost     3900, of pairs of numbers in the code (COST)
//   cuts hidden   the same sum, where the compiler does not see the array
//   cuts mean     5, the mean (MEAN) of three numbers in the code
//   cuts tries    4, counted up by a function that ran four times (AGAIN)
//   cuts parsed   30, of a text in the code (PARSED)
//   cuts price    255, an entry of a table that a number in memory chose, three times (PRICE)
//   cuts packed   9, the last byte of an entry of a table, three times (PACKED)
//   cuts above    100, a number in memory and one of an array in the code (ABOVE)
//   cuts joined   852688, of a number for its upper half (HIGH) and one for its lower half (LOW), put together (JOINED)
//   cuts across   53293, some of the bits (ACROSS) of the same two halves, across their edge
//   cuts green    67, eight bits (GREEN) of a colour of three (COLOUR)
//   cuts blue     72, the lowest bits (BLUE) of a colour that was put together (NEW) of three numbers in the code
//   cuts positive 191, the second byte (POSITIVE) of a word of two products (TIMES) and a 5, as an i64
//   cuts network  112, the last byte (WIRED) of a product (KILO) in the order of the network (WIRE)
//   cuts highest  6, the first of them, of 112000000
//   cuts shrunk   -86, the last byte (SHRUNK) of a sum (HUNDRED), with its sign
//   cuts share    42, a sum over four numbers in the code (ADDED) by their count (SHARE)
//   cuts aligned  16, 13 rounded up to a multiple of 8 (ALIGNED)
//   cuts midpoint 18, of 11 and 25 (MIDPOINT)
//   cuts rotated  40, 5 turned by 3 bits (ROTATED)
//   cuts dotted   167772423, the four numbers of a text in the code (DOTTED)
//   cuts repeated 213, the low byte (REPEATED) of 213 * 257 (DOUBLED), as an i32
//   cuts pages    512, 300 rounded up to a multiple of 256 (PAGES)
//   cuts carry    1, the second byte of the sum of 200 and 100 (CARRY)
//   cuts rest     88, a sum over three numbers in the code (TOTAL) less 512 (LEFTOVER)
//   cuts clear    52, 4148 of such a sum but for one bit (CLEAR)
//   cuts twice    21, 13 rounded up to a multiple of 8 and its lowest three bits (TWOFOLD)
//   cuts slot     16, an entry of a table and 8, without its lowest three bits (SLOT)
//   cuts masked8  8, the entry without them (MASKED8)
//   cuts split    42, a sum of 168 (TOTAL) divided by a 4 that the compiler doesn't know (SPLIT)
//   cuts splitx   the same, where 168 was expected (CHECKED)
//   cuts quarter  the same by a 4 in the code (QUARTER)
//   cuts quarterm the same of 168 in memory
//   cuts lastone  168, the last byte of the 1192 that was expected, of which `all as u8` hands all back and the caller only widens the byte (LASTCALL)
//   cuts turnedround 19, the low byte (TURNEDCUT) of `!1004` (TURNEDROUND)
//   cuts xorconst 216, the low byte (XORCUT) of 1004 ^ 0x1234 (XORCONST), of which optimised code leaves 984; mid16 244, bits 4 to 11 (MIDCUT) of the 16192 that a `u16` holds of 304 * 700
//                 (MIDMUL), of which optimised code leaves 212800
//   cuts widewait 66, the low byte (WAITLOW) of 322, a sum of three bytes (WIDEWAIT) that is kept in a register over a print
//   cuts givenbyte 168, the low byte of 680 (SUM19), given to a function that stores it (PUTGIVEN); givenwhole 208, of a 720 (SUM21) that is given whole and cut there (PUTWHOLE)
//   cuts negwait 8, the low byte (NEGWAIT) of -504, an `i16` that a function returned, cut after a wait
//   cuts oneline  251, the low byte of the -5 that was expected, 17 less 22, both on one line (ONELINE)
//   cuts printwiden 49, the low byte of 305, cut by the function that returns it and widened (PRINTWIDEN) after a println; printcut 51, of a 307 that comes back whole and is cut there (PRINTCUT)
//   cuts addconst 212, the low byte (ADDCUT) of 2004, 1000 more than 1004, of which optimised code makes 24 less, 980; xorwait and addwait the same after a print (WAITCUT, ADDWAITCUT);
//                 addtext 212 again, of 1000 more (TEXTADD) than a 1004 that was read from a text just before (TEXTCUT);
//                 addchain 192 of 609216, that sum times 304, which is 980 * 304 there (CHAINCUT); addloop 240 of 736752, which 6000 numbers went into (LOOPCUT);
//                 addkept with all of it in the struct first (ADDKEPT), and addback with all of it returned (ADDBACK); c_addback2 the same from C (CADDBACK in c/cuts_c.c)
//   cuts callswiden 61, the low byte of 317, widened (CALLSWIDEN) after twelve calls; callscut 63, of a 319 that comes back whole and is cut after them (CALLSCUT)
//   cuts c_waitcut0 73, the low byte of a 329 that waited over a system call, in C (CWAITCUT in c/cuts_c.c); c_waitcut2 the same in optimised C
//   cuts signgiven as signkfar, but its function is given the `i8` (SIGNGIVEN) that the caller cut; it only widens it (SIGNWIDE)
//   cuts signback 237, a sum (MODEK) of which a cast made -19 and another the 237 again (SIGNBACK): the sum's line is the one that made it
//   cuts c_bare0  232, the low byte of 1000, cut in C after a system call (CBARE in c/cuts_c.c); c_bare2 the same in optimised C
//   cuts c_blocks0 7707, the low 2 bytes of 73243, calculated and cut on one line of C (CBLOCKS in c/cuts_c.c); c_blocks2 the same in optimised C. c_blocknext0 and 2: 19914 of 85450, cut on the line after the sum
//   cuts sgnsum, sgnsumn, sgnmul, sgndiv, sgnrem, sgnshr, sgnsensor  one line calculates and cuts to a byte, and the longer number is expected (SGNSUM and the five after it): -56 + 200, -100 + -100, -100 * 4, -100 / 7, -100 % 7, -100 >> 1 and 18 - 21
//   cuts sgneight -46, 200 and 10 of a byte as an i8 (SGNEIGHT), and 200 is bits 5 to 12 of 6404 (SGNTAKEN)
//   cuts sgnmid   152, half of 5 less -300, which is a u32 before it is halved (SGNMID); sgnspan the same of an isize and a usize (SGNSPAN), and sgnlit 35002, of 5 less a -70000 in the code (SGNLIT)
//   cuts sgnlap   17, a seventh of 4000000123 less 4000000000, which is an i32 before it is divided (SGNLAP)
//   cuts sgnstep  12, 14 and -2 as an index is moved, calculated as an isize and kept as a usize (SGNSTEP)
//   cuts sgnowed  700, -300 and 1000 of an i64 as a u64 (SGNOWED); sgnhash -3750763034362896579, 14695981039346656037 less 1000 of a u64 as an i64 (SGNHASH)
//   cuts sgncount, sgnless  -294967396 and -105: 4000000000 less 100 of numbers without a sign, cast to one with a sign (SGNCOUNT), and -5 less 100
//   cuts less32   -1294967173, 4000000123 less 1000000000 as sgncount has it, with no text before it (SGNCOUNT)
//   cuts sgnfew   -400, 100 less than the -300 (SGNFEW) that 12 bits of 3796 are with a sign (SGNWIDEN), which is 1000 and 2796 (SGNRAW)
//   cuts lead32, gap16  295, -5 less -300 as a number without a sign (SGNLEAD), and 100, 40100 less 40000 of two bytes as one with a sign (SGNSHORT): all lie in a struct
//   cuts gap32    123, 4000000123 less 4000000000 as sgncount has it, with no text before it (SGNCOUNT)
//   cuts chain32  -294967166, 4000000123 and 7 as a number with a sign (SGNNEXT), and that is 4000000100 and 23 (SGNFIRST)
//   cuts sgnslot  123, the rest of 4000000123 by 1000 (SGNSLOT), which is an i32 before it is made longer
//   cuts sgnpcm   7232, 40000 of two bytes with its highest bit turned, as an i16 (SGNPCM)
//   cuts sgnboth  649, 64936 divided by the 100 of -600 and 700, and that 64936 is the -600 (SGNBOTH)
//   cuts sgnhalves -325, a quarter of -300 and half of -500, which have two bytes (SGNHALVES)
//   cuts c_twelve0 -299, one more than the -300 that a member of 12 bits with a sign is, in C (CTWELVE in c/cuts_c.c); c_twelve2 the same in optimised C
//   cuts sgnpage  3797, one more than the lowest 12 bits of an i32 of -300 (SGNPAGE), which are a number without a sign; sgnkind 4078, one more than its bits 4 to 15 (SGNKIND)
//   cuts drift    249, the low byte of the -7 that was expected, 993 less 1000, both on one line (DRIFTBY)
//   cuts rightcut 4467, the low 2 bytes of the 70003 that was expected, 270003 % 100000, which its function cuts on that line (RIGHTCUT)
//   cuts rot      "O", a letter that was moved by 3 (ROT)
//   cuts mix      ")", of a letter of each of two texts in the code (MIX)
//   cuts disc     225, of 250 less a tenth (DISC)
//   cuts folded   237, of 4 by a loop of three lines (TRIPLE, SEVEN, FLIP) and a last one (LESSONE)
//   cuts thrice   72, of 9 by a function of the library that turns it, called on three lines (ONCE, TWICE, THRICE)
//   cuts later    212, of a byte of 205 (LATER)
//   cuts eighth8  208, the same without its lowest three bits (EIGHTH8)
//   cuts tenth    -7, of -70 (TENTH)
//   cuts long     -21 in 8 bytes, of -7 and 3 in 4 (LONG)
//   cuts blue24   50, the lowest byte of a colour of 24 bits, 13132850, that lies under another number (UNDER24, BLUE24)
//   cuts mid24    67, bits 4 to 11 of it (MID24)
//   cuts nib12    12, the lowest four bits of 2748, which has 12, under another number (UNDER12, NIB12)
//   cuts wirehi   10, the upper half of a byte of 112000000 (THOUSAND) in network order (WIREHI)
//   cuts wiretwo  4464, the lowest two bytes of 70000 (THOUSANDS), read one by one in network order (WIRETWO)
//   cuts lastbe   208, the last byte of 13 and 720 (HIGH16, LOW16) side by side in network order (LASTBE)
//   cuts lastle   the same byte, which is the first one with the lowest first (LASTLE)
//   cuts under0   the same byte of 720 with a 0 above it, by a cast there and back (LOW8OF)
//   cuts lastle0  the same one as the first byte (LASTLE0)
//   cuts lastbe0  the same one as the last byte in network order (LASTBE0)
//   cuts bluele   50, the first byte (BLUELE) of the colour that lies under another number
//   cuts inwire   112, the last byte of 70000 (WIRELEN) in network order, where it was put
//   cuts counted  13631489, of 13 and 7020 (HIGH32, LOW32) that were stored side by side, and counted up as one number (PLUS5, SHIFT12)
//   cuts round8   55834581872, the same number rounded up (ROUND8)
//   cuts spent    7, a difference (LEFT) after a check of the same two (ENOUGH), which an optimising compiler makes one instruction of
//   cuts twins    42, the second (TWIN2) of two products of the same numbers (TWIN1)
//   cuts tripled  12, computed in a loop (STEPS, INLOOP)
//   cuts taxed    121, of 100 and 29 by an eor (TAX) in a function that an optimising compiler puts into the one that calls it (TAXED)
//   cuts exceeds  1, the answer of a comparison (EXCEEDS)
//   cuts upper16  253, the upper byte (UPPER16) of -720 (STEP16), which is a member of two bytes between two others
//   cuts summed   156, the sum (TOTAL) of three numbers in a vector
//   cuts quad     309, 9 more (QUAD) than a number that is read as four bytes
//   cuts ring     3, the lowest three bits of a sum (RING)
//   cuts ring0    0, the same of another one
//   cuts middle3  5, the three bits above those (MIDDLE3) of a sum
//   cuts clip8    -56, the sum of 300 and 156 in a member of one byte (CLIP8), which is read and widened after that (WIDENED)
//   cuts clip16   -31072, a product in a member of two bytes (CLIP16)
//   cuts clip1    -56, of 152 alone (CLIP1)
//   cuts clip8now the first of these, with no system call before it is read
//   cuts clip8far the same, where the sum (CLIPSUM) and the store (CLIPPUT) have a line each
//   cuts ones     268435448, of a number below 0 in two halves whose lowest bits were set after that (ONES)
//   cuts recount  5, a 4 of a number that was parsed, as in locked, where one function counts it up (ADDREAD) and takes it out (TAKEREAD)
//   cuts flagsoff 11, two more than 9 (FLAGSUM), of which a mask in a register clears nothing (FLAGSOFF)
//   cuts flagscut 3, of the 11 by a mask of 8
//   cuts alignto  64, 24 more than 40 (ALIGNSUM), which is a multiple of 16 (ALIGNTO)
//   cuts aligncut 64, of 65, rounded down
//   cuts lowbits  11 (LOWSUM), all in its lowest 8 bits (LOWBITS)
//   cuts lowcut   3, its lowest 3 bits
//   cuts orto     7, of the same two by an `or` (ORTO), and xorto 3 (XORTO); addtok and ortok, of two constants, of which nothing says how many numbers they are; addthreek
//                 the same of what ADDTHREE adds
//   cuts addto    11, a 4 above another member (READERS) and a 7 that the sum shifted there itself (ADDTO); addto2 the same through memory
//   cuts dayput   8, the lowest 5 bits of 456 (DAYSUM), which is too long for its member of a word (DAYPUT, DAYREAD)
//   cuts tint     132, the lowest byte of 900 (TINTSUM) between two others (TINT, TINTREAD)
//   cuts fits     16 (SUM6), which its member of 6 bits has room for (PUT6, GET6)
//   cuts c_bits0  8, the lowest 6 bits of 456 in a bit field of C's (CBITS, CBIT6); c_bits2 the same in optimised C
//   cuts hilong   7, one more than the second member of a struct in one register (HIUP), read in 8 bytes (HILONG)
//   cuts hilow    4465, the lower two bytes (HILOW) of the first member of such a struct, 70001
//   cuts smallb   -56, of 456 (SMALL), a member of one byte with a sign beside two others, in a register (SMALLB); smallref the same in memory (SMALLREF)
//   cuts size10   232, the low byte (SIZELOW) of 1000 (TIMED), which has all of its member's 10 bits but three (SIZE10); size12 160, of 4000 in 12 (SIZE12); size9 244, of 500 with 0 above
//                 it (SIZE9)
//   cuts smallneg -24, of -20 and -4 (SMALL), all of which the member of one byte has (SMALLB)
//   cuts c_triplec0  388, the lowest 9 bits of three times a 300 that lies above two other members (CTRIPLEC, CC); c_triplec2 the same in optimised C
//   cuts c_after0  301, the size after a 300 in a member of 12 bits (CAFTER), which optimised C, c_after2, calculates in its word
//   cuts c_passboth0  35 again, that a line before the one that took it out (CTAKE) read with the member above it, for another number (CREST); c_passboth2 in optimised C
//   cuts packkind  44, the low byte (PACKCUT, PACKWIDE) of a 1068 that was then put below a 5 in a word (PACKKIND), of which the lowest byte is read again (PACKLOW)
//   cuts c_passes0  35, the upper byte (CUPPER) of 9029 (CWITH), the second of three members of two bytes in one register that CPASSES hands on; c_passes2 the same in optimised C
//   cuts putfour  12, the lowest 4 bits (LOWFOUR) of 2748 (TIMES12), which was put as the lowest 12 bits into a word (PUTLOW12), each after a system call; puteight 188, the lowest 8 (LOWEIGHT);
//                 and putfourk 12 again, where a constant says nothing of what the product is
//   cuts seekpos   0, the upper half of a 28 (SEEKMAKE) that was stored (SEEKKEEP), made longer (SEEKWIDEN) and read (SEEKSPLIT); seekneg 4294967295, of -12; and seekposfar and seeknegfar
//                 the same with a system call before the read
//   cuts flagged16  4485 as flagged (WITHOUTFLAGS, FLAGGED), of numbers that were parsed as two bytes; flaggedfour 1677, of a 9848 and a 21 that were; and flaggedone 4471, of 20848 and 7, a
//                 number of one digit
//   cuts c_midtimes0  1904, 12 bits of 300 times 20 (CMIDTIMES), a member above another one and below a third; c_midread0 the same, only read (CMIDREAD); c_bigread0 that of 8 bytes (CBIGREAD); c_widesum0 144, 8 bits of
//                 60 times 5 and a 100 that is a wider member, and was a number of its own before the others were put above it (CWIDESUM); c_next240 301, one more than a member of 24 bits (CNEXT24); and each with a 2 at the end, of optimised C
//   cuts c_usedmid0  901, one more than 3 times a member of 300, which a register kept over a call with all of the word in it, and the others of `came!`: what comes along with a member that
//                 is calculated with in its word (c/cuts_c.c); each with a 2 at the end, of optimised C
//   cuts modek    7, bits 6 to 8 (OWNERK) of 488, a sum of two constants (MODEK), and modekfar the same after a system call; datekfar 45, bits 9 to 15 (YEARK) of 23415, and flagkfar 35, the
//                 low byte (FLAGK) of 291; wrapkfar 5, bits 6 to 8 of the 4464 that a cast to 16 bits left of 70000
//   cuts bytefar  69, bits 8 to 15 (BYTEW) of 19088743 (MAKEW), after a system call; octetfar 35, bits 16 to 23 (OCTETW), and innerfar 86, bits 4 to 11 in two steps (INNERW)
//   cuts signkfar -19, the lowest byte (SIGNK) of 237 (MODEK) as an `i8`
//   cuts c_minus0 -45, the lowest byte (CMINUSCUT) of 211 (CMINUS) as an `int8_t` in C, and c_minusover0 -106 (CMINUSOVERCUT) of 406 (CMINUSOVER); c_signed0 -19 (CSIGNED) of a Rust sum of 237 (SUM32);
//                 c_minus2, c_minusover2 and c_signed2 the same in optimised C
//   cuts wraps8   44, of 200 and 100 in a `u8` (WRAPS8), a `u32` of the caller's; wraps16 13392, of 300 times 700 in a `u16` (WRAPS16); check8 94, a sum of three bytes in a loop (CHECK8)
//   cuts below16  -40, of -50 and 10 in an `i16` (BELOW16), a number of the caller's of 4 bytes; third2 4, one more than the last of three bytes that lie in one register (THIRD2)
//   cuts modeki   7, bits 6 to 8 (OWNERK) of 488, 448 more than 40 (MODEKI); under16 25546, 10 less 40000 in a `u16` (UNDER16); cutbelow 212, the lowest byte (CUTBELOW) of -300 as an `i32` (LESS32)
//   cuts nextcut  113, the lowest byte (NEXTCUT) of 4465, one more than 70000 as a `u16` (NEXT16); castsum 5164, of 70000 as a `u16` and 700, where the 70000 is a sum (CASTSUM)
//   cuts below64  4294967289, the low 4 bytes (BELOWCUT) of 3 less 10 in a `u64`, 18446744073709551609 (BELOW64); belowi64 the same of an `i64`, -7 (BELOWI64)
//   cuts ones8    221, the byte (ONES8CUT) that a struct keeps of 10 less 45 in an `i32` (ONES8); ones16 65501, two bytes of it (ONES16CUT, ONES16); ones8read the first after a system call
//   cuts dec8     255, of 0 less 1 in a `u8` (DEC8), which the caller widens; negsum -35, of -50, 10 and 5 in an `i16` (NEGSUM); big8 205, of 5 and 200 in a `u8` (BIG8), where the compiler can take 56 away
//   cuts xor16    53, the low byte (XORCALL) of 821, the bits that differ in 308 and 513, two `u16` (XOR16); or16 the same of `|` (ORCALL, OR16); xorlow 53 of 821 again (XORALL), cut by a function that got it as its parameter (LOWOF)
//   cuts longshift 0, the low 4 bytes of 8589934592, 2097152 times 4096 (LONGSHIFT)
//   cuts under16more 25551 and below16more -35, the same (UNDER16MORE) and -50 and 10 (BELOW16MORE) with 5 more in a second sum
//   cuts putk     4464, the low 2 bytes (PUTCUT) of 70000, 456 less than a parameter that went in a struct as a `u16` before (PUTK); shiftplus 130, the lowest byte (SHIFTCUT) of 65410 (SHIFTPLUS)
//   cuts lower16  5164, of 70000 as a `u16` and 700 (LOWER16); lowboth 61, of 4660 and 9 as bytes (LOWBOTH); bywide 13392, the low 2 bytes (WIDECUT) of 210000 (BYWIDE)
//   cuts lowand   61, the lowest byte of 4660 and 9 (LOWAND), which leaves 4669 in the register; lowandwide the same as a `u32` of the caller's, which cuts it
//   cuts addten   74 of a member of 1027 that is counted up by 7 times 10 in its word (ADDTEN)
//   cuts addthree 25, the same by 7 times 3 (ADDTHREE)
//   cuts darker   240 of 250 (DARKER), the first of four bytes in a register of which the others are 255; less300  -50 of it, as an `i32` (LESS300)
//   cuts flaggedk  as flagged, of two constants: nothing says there that the compiler did not calculate with several members in a word
//   cuts c_triple0  900, three times a 300 (CTRIPLE) in a member of 12 bits (CID); c_triple2 the same in optimised C
//   cuts down64   12, a `u32` of the 12 that a sum of two `u64` made (NEXT64) and a calculation after it left as it was: less its remainder by 4 (DOWN64), its remainder by 1000 (REST64,
//                 rest64) and the remainder of that by 500 (REST500, rest500), the same of -12 in an `i64` (NEXTBELOW, DOWNBELOW, nextbelow64); and by a number of the program's: divided by 1 (once64), with 0 added (plus64), times 1 (times64),
//                 an `or` with 0 (or64), and a shift by 0 (shift64)
//   cuts less64   12, the remainder by 1000 of the 24 of a sum less the program's own 12 (LESS64)
//   cuts withup0  12, the first member of a struct of 8 bytes that has a 0 above it (TWOIN64): the whole of it is taken as one number, whose remainder by 1000 goes on (WHOLE64)
//   cuts lessup   the same, where the member above was a 1 and was counted down before (LESSUP)
//   cuts withup8, lessup8  the two with a remainder of 8 bytes (WHOLE8), of which 4 are taken later
//   cuts midbelow, midlater, fixed32, fixed16  -10, the middle of -12 and -8 (MIDBELOW), and the same after a print, over which it is kept in a register that the print saved; -196608, the product of two numbers with 16 bits behind the point (FIXED32; fixedup: 196608, above 0); and -768, the same of 2 bytes with
//                 8 bits (FIXED16): each is shifted down in more bytes than it has
//   cuts fixedwide, byzero, byrem  -768 of FIXED16 widened by its caller, 0 of -500 / 1000, and -234, the remainder of -5234 by 1000 (BYREM)
//   cuts hash16, hash8  40503 and 55, the upper 2 bytes (HASH16) and the third byte (HASH8) of 2654435761, a `u32` with its highest bit set
//   cuts byk, byten, bystored, byshort, bydur  -5, -12, -7, -9 and -5, quotients of numbers below 0 by 1000 and 10 (BYK, BYTEN, BYSTORED, BYSHORT, BYDUR) of which 4 or 2 bytes go on: optimised code multiplies, shifts with zeros above and adds the sign's bit
//   cuts byquarter, byplus1, byfive  -25, -12 and 5: a quotient by 4 (BYQUARTER), a number shifted down with 1 added (BYPLUS1), and 5000 by 1000
//   cuts bywhole  -5, the lower half of -4294967301, a quotient that the program stores whole (BYWHOLE) before it casts it
//   cuts byunsigned  5, the lower half of 4294967301, a quotient of numbers without a sign (BYUNSIGNED)
//   cuts readport 133, the upper byte (PORTREAD) of a port that was read through a pointer, parsed from the text 34065; madeport the same of the sum of 34000 and 65 (PORTPUT)
//   cuts halfword  -10 as the lower half of 9223372036854775798, half of a `u64` (HALFWORD)
//   cuts udivk, udivus, udivday, udivhour, udivten, udiv32  5, the lower half of 4294967301 (the last one 306783, of 4294967), a quotient without a sign by 1000 (UDIVK), 1000000, 24, 3600000 and 10, and of a `u32` by 14
//   cuts upre32000, upre458752, upre1792w, upreown  5, quotients by 32000 and 458752 of a `u64` and by 1792 of a `u32`, whose shift in front is by whole bytes (UPRE), and (3000000 >> 8) / 3 as the program's own
//   cuts udivlater  307, 60 times the lower half of a quotient by 1000, and 7: the division is on one line (UDIVLATER1) and the value is made on the next (UDIVLATER2)
//   cuts udivfield  7, a member at bit 32 by 10 (UDIVFIELD)
//   cuts eighths  1480, eight times the lowest 13 bits (EIGHTHS) of two bytes in network order: the offset of a fragment in an IPv4 header
//   cuts rounded  33, of 16 that is 16 once more on its way (ROUND1 to ROUND4)
//   cuts twicelow 93, twice the lowest byte (TWICELOW) of a 300 that was parsed from a text (NUMBERIN), with two bits turned over
//   cuts undone   32, of 16 by one more, one less and twice (UNDO1 to UNDO3)
//   cuts shifted3 522, of 1040, with a shift between two sums (SHR1 to SHR3)
//   cuts cast3    -172, of 70, with a cast between a sum and a product (CAST1 to CAST3)
//   cuts div3     17, of 70, with a quotient of 10 by 10 between two sums (DIV1 to DIV3)
//   cuts sum3     134, of 20 and two numbers in the code, by the library's sum on the second line (SUM1 to SUM3)
//   cuts even3    18, of 13 without its three lowest bits (EVEN1), one more and twice (EVEN2, EVEN3)
//   cuts roundup1 9, of 1 that is rounded up to 8, by a sum and a mask that leaves it (ROUNDUP1, ROUNDUP2), and one more (ROUNDUP3)
//   cuts roundup8 8, of 1 that is rounded up (ROUNDUP8, ROUNDUP9)
//   cuts roundup8r the same where 1 is right
//   cuts forked3  345, of 300 and its low byte (FORKED1, FORKED2), and one more (FORKED3)
//   cuts halved3  30, of 300 in two pieces (HALVED1, HALVED2) that are added up (HALVED3)
//   cuts halfup8  8, the lower half of 4294967304 (HALFUP1), where the line that takes it has a mask that leaves the 8 (HALFUP2)
//   cuts halfneg  4294967288, of -24 by a third of it, -8 (HALFNEG1), and a cast to a number without a sign (HALFNEG2)
//   cuts unsigned3 424, of -51 by a cast that makes it 205 (UNSIGNED1), and two more lines (UNSIGNED2, UNSIGNED3)
//   cuts masked3  135, of 300 by a mask that leaves 44 (MASKED1), and two more lines (MASKED2, MASKED3)
//   cuts narrow3  90, of 300 by a cast to a byte (NARROW1), and two more lines (NARROW2, NARROW3)
//   cuts readup   17, the second byte of a parsed 4464, shifted up and down again on one line (READUP); readsigned 279, the same with a sign and by 4 bits fewer (READSIGNED)
//   cuts narrow64 16, of 4294967299 by a cast to 4 bytes (NARROW641), and two more lines (NARROW642, NARROW643)
//   cuts longer   -56, the sum of -60 and 4 (LONGER1), in 8 bytes (LONGER2)
//   cuts sumup8   8, the sum of 3 and 5 (SUMUP8), which a mask leaves as it is (SUMUP9)
//   cuts sumcut8  8, of 6 and 5, where the mask makes it of 11
//   cuts sumup8c  the first one of numbers in the code
//   cuts next8    8, one more (NEXT8) than a 7 that was between two others in a word (PACK8)
//   cuts backward 70001, one more (AGAIN) than 70000, of which the bytes were put in the other order and back
//   cuts port2    4485, the lowest two bytes of the sum (PORT2) of 70000 and 21, which goes into a struct in the network's order and comes out in its own (TOWIRE, FROMWIRE)
//   cuts port1    4465, those of one more (PORT1) than 70000
//   cuts fragment 4485 again, of which a mask takes 13 bits (FRAGMENT) after its bytes are in their own order: that is all of it
//   cuts pair2    4485 again, which is stored as two bytes and put together from them (PAIR2)
//   cuts c_byte0  -56, the lowest byte of the sum of two numbers that were read from text, in C (CBYTE in c/cuts_c.c); c_byte2 the same in optimised C
//   cuts c_next0  8080, one more than a port (CNEXT), written and read in network order by C's `htons` and `ntohs`; c_plus0 8100, of two (CPLUS); c_size0 4485, the lowest two bytes
//                 of a sum in four (CSIZE); c_raw0 42015, that 8100 as the bytes lie in network order (CFILL); c_next2 and so on the same in optimised C
//   cuts constpair 61, the lowest byte of the first of two numbers, 4669 and 100, that the code has as one constant; constlong the same of one number of 8 bytes that has the same bits;
//                 constbelow 24, that of -1000 in an `i64`, and constsigns, that of -1000 with a -1 after it;
//                 constsecond 100, the second of 4669 and 100 (SECOND), and constsecondnow, with no system call before that; constupper the upper half of the number (UPPERHALF);
//                 constthree 300000, the last of three members (OFONES);
//                 halvesread 700, the first of two numbers that were written one after the other, and read as one word (KEEPLO);
//                 listhi 6, one more than the second of two numbers that were written one after the other (LISTHI), and idxkind the price that the first of three such members chooses (IDXKIND);
//                 listreal 2734, one more than the upper 24 bits of 699678, a product (LISTREAL), and idxwhole the price that a `usize` chooses (IDXWHOLE);
//                 constblue 32, the red of a colour whose last two bytes are 255, and constdeep 64536, the red of one of 16 bits each that ends with three 0xffff;
//                 conststatic 100, the second of a static's 4669 and 100 (SECOND), read through a pointer; consteight 2, the second of eight bytes; constshown 4464 of a static 70000 (HALFOF), which the
//                 assert expects; consttable 1, the second of the four bytes of an entry of a table;
//                 constend 100, the end of 0..100; constred 7 and constgreen 1, the first and the second of four bytes; constlo 700, the first of two numbers of 2 bytes; constreal 4464 of 70000
//   cuts brighter 42, twice a 21 (BRIGHTER), which goes into a word below two zeros (RGBWORD): the three come in one register
//   cuts nexthost 22, one more than a 21 (HOSTADD), as the last of four bytes, the others of which are 0 (HOSTWORD)
//   cuts topwords 5, which a line made of 17 and 4 (WORDS4), and which is taken out of a word that another number had no bits in the place of (TOPWORDS)
//   cuts quadwords 20, four times (QUADWORDS) that 5, where it is the upper half of a byte
//   cuts netprice 140, 7 less than three times 49 (FULLPRICE), by the same sum in two branches (NETLONG, NETSHORT)
//   cuts halfif   50, one more than 49 (HALFIF1), and half of it where that is over 100 (HALFIF2)
//   cuts be2      10, the upper 5 bits (TOPBE2) of 20498, which PUTBE2 put in memory with its highest byte first; be8 of 5769731616586858503 (TOPBE8, PUTBE8); becopy as be2, copied before it is read
//   cuts lowoflong 207, the lowest byte (LOWOFLONG) of 12885125583, of which 223695 is the lower half
//   cuts keepshort 188, the lowest byte of 700, that KEEPSHORT was given as a `u8` and made longer after a print; sumkept 13, a sum of bytes (SUMBYTES) that SUMWIDE made longer after one;
//   cuts bytekept 173, the lowest byte (BYTEKEPT) of a sum, that KEPTPUT stored after a print; firstof2 44, the first of two bytes given by value (FIRSTOF2)
//   cuts nextsum 45, the lowest byte (NEXTSUM) of 301, that NEXTPUT stored on the line after; nextwide the same, made longer there (NEXTWIDE); cret 45, that a function of Rust's returned as C has it, whose
//                 mask has the line of the closing brace (CRETEND) and not that of the cast (CRET); cpar the same of a parameter, where no step has another line (CPAREND)
//   cuts lowof64  1565866, the lower half (LOWOF64) of 90195879082 (SEVEN64), that the caller made longer again (WIDEN64)
//   cuts slot64   700, the lowest 11 bits (SLOT64) of 21474837180, of which 700 is the lower half too; slot32 the same by a cast (SLOTCAST) and a mask of it (SLOT32); keptlong 700, its lowest two bytes, cut after a print (KEPTLONG)
//   cuts keptmore 5164, the lowest two bytes of 70700 on the same line (KEPTLONG)
//   cuts ret64    700, the lowest two bytes (RET64) of 21474837180, which another function returned; kept32 44, the lowest byte (KEPT32) of the 70700 that another returned, after a print
//   cuts tailwide 44, the lowest byte (TAILCUT) of 70700, given on by a function that ends there; TAILPUT only made it longer. taillow 44, that a function cut itself (TAILLOW), given on by one with a short number
//   cuts keptsum  49, the lowest byte (KEPTCUT) of 305, cut before a print; KEPTSUMPUT only made it longer after that
//   cuts wholenext 45, the lowest byte (WHOLECAST) of 301, a sum (WHOLESUM) that was stored whole before; WHOLEPUT stored the byte. hinext 45, bits 8 to 15 (HICAST) of 77065, that HIPUT stored
//   cuts portlow  133, the lowest byte (LOWPORT) of the port 4485 that lies in the network's order; portten 389, its lowest 10 bits (TENPORT); portraw 8, the upper 4 bits (RAWPORT) of the two bytes as they lie there
//   cuts wirelast 149, the lowest byte (WIRELAST) of 210000021 (PRODUCT4), which lies in the network's order
//   cuts wirehigh 3204, the upper half (WIREHIGH) of that
//   cuts turnhigh 12, the first byte (TURNHIGH) of a number that was turned for memory (TURNPUT) and back again (TURNBACK); turnlow 149, its last (TURNLOW)
//   cuts wirelow  22677, its lower half, which `as` leaves (WIRELOW)
//   cuts readtwice 4485 of two bytes that were stored one by one and are read one by one, with the first stored once more after that (PUTOTHER), the same byte; readtaken, 200 that way, where
//                 `mem::take` leaves a 0 (TAKEHIGH); pieces13, 70300 that comes through a socket in 1 and 3 bytes into a zeroed buffer (ZEROED), and pieces1111, in four times one
//   cuts wire13   6293, the lowest 13 bits of that (WIRE13), and wire11 149, the lowest 11 (WIRE11); flagged 4485, the lowest 13 of 20869 (FLAGGED, WITHOUTFLAGS), which was not turned
//   cuts fieldlow 4464, the low 2 bytes of a member of 70000 (WRITTENLOW), which main widens (FIELDMAIN); serialcut 44, the low byte (SERIALCUT) of the 300 in a struct of one member (SERIAL);
//                 sizecut 300, a sum of two `usize` kept in a `u32`
//   cuts heldone  255, of 0 less 1 in a `u8` (HELDONE), widened after a system call; heldcut 44, the lowest byte (HELDCUT) of the 300 that a sum made before one (HELDSUM); heldread 61, the
//                 lowest byte of a 4669 that was read (HELDREAD)
//   cuts heldbits 127, the lowest 7 bits (HELDBITS) of that 255; heldnow the same without a call between (HELDNOW), heldself taken of the `u8` itself (HELDSELF); held16 127 of the 65535 that 0 less 1 is in a `u16` (HELDTWO, HELD16);
//                 held32 127 of the 4294967295 that it is in a `u32` (HELDFOUR, HELD32); heldwide that 255 in an `i64`; heldbelow the -1 that 0 less 1 is in an `i8` (HELDBELOW), in an `i64`
//   cuts sixbits  2, the lowest 4 bits (SIXBITS) of the 66 that 10 less 200 is in a `u8`; sixnow without a call between (SIXNOW), sixself of the `u8` itself (SIXSELF) and sixselfnow without
//   cuts sixwide  2 like sixselfnow, in a `u32` (SIXWIDE); sixlines where one function has the sum (SIXLESS) and the mask on two lines (SIXLINES)
//                 a call (SIXSELFNOW); heldsix all of it; six16 the lowest byte (SIX16) of the 65346 that it is in a `u16` (HELDTWO)
//   cuts slotof   4464, the low 2 bytes of 70000 that a function returns as a `u16` (SLOTOF), and main widens (SLOTMAIN); slotcut the same of a `u32` (SLOTALL) that main cuts (SLOTCUT)
//   cuts widened  255, of 0 less 1 in a `u8`, which main widens; keepslow 44, the lowest byte of a parameter of 300 (KEEPSLOW); maincuts 188, that of 700, which a function made in a `u16`
//   cuts pairfar  4485 (PORT2) that was stored in two bytes, the high one first (PAIRHIGH, PAIRLOW), and is read after a system call; pairmoved, where a block copy brought them there
//   cuts wiremoved  4485 (PORT2) that was stored at once in the network's order, where a block copy brought it there
//   cuts pages2   512, of 300 in the code (PAGES1, PAGES2)
//   cuts month    3, of a date that a function parsed and packed (PACKED3), whose month of 11 a mask then cut (MONTH)
//   cuts month8   0, of a month of 8 by the same mask
//   cuts monthin  4, a month that the same mask leaves as it is (PACKEDDAY); monthout 3, of 11, and monthnext 0, of one more than 7 (PACKEDNEXT), which it cuts (MONTH)
//   cuts monthup  12, one more than 11, counted up in its place in a date (NEXTMONTH), all of which is taken out (WHOLEMONTH)
//   cuts locked   5, a 4 that lies in a word above another member (LOCKED) and was counted up there (LOCKREAD)
//   cuts strides  2999999979, of 3000000000, -7 and 3 (STRIDES)
//   cuts strides2 3000000021, of the same (STRIDES2)
//   cuts tenths8  20, a tenth of a byte of 205 (TENTHS8)
//   cuts percent8 78, of a byte of 200, by 100 and 255 (PERCENT8)
//   cuts tenths16 6523, a tenth of one more than 65236 in two bytes (TENTHS16)
//   cuts angle16  330, of -30 (ANGLE16)
//   cuts angle16m the same of -30 in memory
//   cuts gaugecut  233, the low byte of 99000 and 1068 (GAUGERAW) and 5 more (GAUGECUT); gaugelow the same with 44 expected; gaugewrap 34537, the same with 2 bytes on one line (GAUGEWRAP)
//   cuts gaugebytes 314, the sum of the two lowest bytes of 99000; gaugejoined 33465, 1 more than the number of the two; gaugewhole 305419897, the same of all four of 305419896;
//                 gaugeturned 11269, of the two of 1068 turned round; textgaugebytes and so on the same of numbers that were parsed
//   cuts gaugespan 3000000000, the difference of 1703000000000 and 1700000000000 as a u32 (GAUGESPAN)
//   cuts textgaugecut, textgaugewrap, textgaugespan the same of numbers that were parsed; and of the low byte of 99000 and of other parts: textgaugemasked, textgaugelow, textgaugethird,
//                 textgaugesigned, textgaugeupper, textgaugeboth, textgaugesmall (200), and in C textgaugeclow and textgaugecint, which takes 4 bytes of 5000000000
//   cuts wrapped8 205, of -51 (WRAPPED8)
//   cuts turn2    167, of 5 and 7 that come by one load (TURN2)
//   cuts huered   10, huegreen 20, hueblue 72 and huelow 200, members of a word of three numbers that a getter takes out of it (HUERED, HUEGREEN, HUEBLUE, HUELOW), debug only; with a 2 behind it, after a print
//                 huebyte 72 and huebytewhole 20 are hueblue and huegreen of members that came as bytes, debug only
//   cuts ononeline 17, bits 8 to 15 of 70005, calculated and taken out on one line (ONONELINE), debug only
//   cuts argcount  12, of how many arguments there are (OFARGS); seats N, fee N: 37 (SEATS) and 17 (FEE) of the text "12" and of whether N is more than 4; textonly 41, of that text alone (TEXTONLY)
//   cuts topped    255, the most that fits, of 200 and 100 (TOPPED); topped16 65535 (TOPPED16), topped32 4294967295 (TOPPED32); fullest 255, which the code has
//   cuts oneword 0, a member of a struct that is written as one number (INONEWORD), debug only
//   cuts c_meter0 -12334, the difference (CMETER in c/cuts_c.c) of two numbers that sscanf read out of a text; c_meter2 the same in optimised C
//   cuts turn17   585105410, of 70000 that is turned by hand (TURN17)
//   cuts turn33   the same of a number of 8 bytes (TURN33)
//   cuts mixed3   645, of 5, 60 and 700 by an exclusive or (MIXED3), which are members of 4, 8 and 20 bits of one word (PACKED20)
//   cuts apart2   88, of 300 and 212 in a constant array (APART2)
//   cuts apart4   the same of 400, 100 and 212 in 4 bytes each (APART4)
//   cuts textlow  44, the low byte of 300, which was parsed from a text and lies in a vector
//   cuts lowest   201, the low byte (LOWEST) of a sum (AGAIN), where the number that the sum is one more than has the same upper byte
//   cuts lowest2  the same of a sum that is not checked (AGAIN2)
//   cuts byteof   -56, the low byte of a sum (BYTEOF) of 300 and 156, which come from text
//   cuts fnv1000, adler1000  a checksum over 1000 bytes: FNV (FNV), and Adler (ADLER)
//   cuts fnvint   FNV over 1000 bytes that an `i32` counts (FNVINT)
//   cuts fnvlow   the lower two bytes (FNVLOW) of an FNV over 200 bytes
//   cuts twopanics  a panic for an FNV over 200 bytes, which is caught, and one for 47, made of two numbers (EITHEROF)
//   cuts endstart 123, the difference of 1769000000123 and 1769000000000 as a u32 (ENDSTART), for which optimised code loads 4 bytes of each; endbelow of two i64 below 0 as an i32 (ENDBELOW)
//   cuts hashtag  145, a byte of a hash of 8 bytes and 97 (HASHTAG); hashsum 53788, two bytes of a sum (HASHSUM); hashslot 17, six bits (HASHSLOT); hashbits 239, a byte from bit 4 on (HASHBITS)
//   cuts hashless 2216829636, 4 bytes of a hash of 2^63 and more less 97 (HASHLESS); arrayless 123 again, of two entries of an array in the frame (ARRAYLESS)
//   cuts low8l    123, a byte of the difference of two u64 (LOW8L)
//   cuts one32    295, of a u32 of 300 and one of 5 (ONE32); inpair of a 300 that one register copied with the 7 beside it (INPAIR), inconst where the code has the two; bothofpair 293, of those two (BOTHOFPAIR)
//   cuts bytes8   60, of the first and the fifth of eight bytes (BYTES8)
use std::hint::black_box;

#[repr(C)] #[derive(Clone, Copy)] struct Sum { all: u64, other: u64 }
#[derive(Clone, Copy)] struct Row { id: u64, n: u64 }
#[repr(C)] #[derive(Clone, Copy)] struct Parts { a: u16, b: u16, c: u32 }
#[repr(C)] #[derive(Clone, Copy)] struct Pair { lo: u32, hi: u32 }
#[repr(C)] #[derive(Clone, Copy)] struct Bytes { before: u8, n: u8, after: u8, last: u8 }

fn pause() { println!("."); } // a system call

// Text literals lie side by side: the "-" of one can be before the digits of the next.
#[cfg(debug_assertions)]
#[inline(never)] fn amount(s: &str) -> Option<i64> { s.parse().ok() }

#[inline(never)] fn fill(s: &mut Sum, a: u64, b: u64) { s.all = a.wrapping_mul(b); } // FILL
#[inline(never)] fn short(s: &Sum) -> Row { Row { id: 1, n: s.all as u16 as u64 } } // SHORT
#[inline(never)] fn masked(s: &Sum) -> Row { Row { id: 1, n: s.all & 0xff } } // MASKED
#[inline(never)] fn flipped(s: &Sum) -> Row { Row { id: 1, n: s.all ^ 0x1000 } } // FLIPPED
#[inline(never)] fn cleared(s: &Sum) -> Row { Row { id: 1, n: s.all & !0x1000 } } // CLEARED
#[inline(never)] fn minus(s: &Sum) -> Row { Row { id: 1, n: s.all - 0x1000 } } // MINUS
#[inline(never)] extern "C" fn made(a: &u64, b: &u64) -> u64 { a.wrapping_mul(*b) } // MADE
#[inline(never)] extern "C" fn pack(n: u64, m: u32) -> Pair { Pair { lo: n as u32, hi: m } } // PACK
#[inline(never)] extern "C" fn packhi(m: u32, n: u64) -> Pair { Pair { lo: m, hi: n as u32 } } // PACKHI
#[inline(never)] extern "C" fn parts(n: u64, m: u16, k: u32) -> Parts { Parts { a: n as u16, b: m, c: k } } // PARTS
#[inline(never)] extern "C" fn both(a: &u32, b: &u32) -> Pair { Pair { lo: *a + 3, hi: *b + 1 } } // BOTH
#[inline(never)] extern "C" fn sethi(p: Pair) -> Pair { Pair { hi: 9, ..p } } // SETHI
#[inline(never)] extern "C" fn over(n: u64) -> u64 { n & 0xffff_ffff_0000_ffff | 0x9_0000 } // OVER
#[inline(never)] fn keep8(r: &mut Bytes, n: u64) { r.n = n as u8; } // KEEP8
#[inline(never)] fn sum8(r: &mut Bytes, a: &u8, b: &u8) { r.n = a.wrapping_add(*b); } // SUM8
#[inline(never)] fn divu(a: &u32, b: &u32) -> u32 { *a / *b } // DIVU
#[inline(never)] fn divi(a: &i32, b: &i32) -> i32 { *a / *b } // DIVI
#[inline(never)] fn sum(a: &i32, b: &i32) -> i32 { a.wrapping_add(*b) } // SUM
#[inline(never)] fn turned(b: &[u8; 4]) -> u32 { (b[0] as u32) << 24 | (b[1] as u32) << 16 | (b[2] as u32) << 8 | b[3] as u32 } // TURNED
#[inline(never)] fn next(b: &[u8; 4]) -> u32 { ((b[0] as u32) << 24 | (b[1] as u32) << 16 | (b[2] as u32) << 8 | b[3] as u32) + 1 } // NEXT
#[inline(never)] fn loaded(n: &u64) -> u8 { *n as u8 } // LOADED
#[inline(never)] fn loaded_over(n: &[u64; 2]) -> u8 {
    let all = n[1]; // LOADOVER
    pause(); // LOADPAUSE
    all as u8
}
#[inline(never)] fn loaded_all(n: &[u64; 2]) -> u8 {
    let all = n[1]; // LOADALL
    all as u8 // LOADPART
}
#[inline(never)] fn times(a: u32, b: u32) -> u32 { a.wrapping_mul(b) } // TIMES
#[inline(never)] fn byte(r: &mut Bytes, n: u32) { r.n = n as u8; } // BYTE
#[inline(never)] fn four_times(r: &mut [u32; 2], n: u8) { r[0] = u32::from(n) * 0x0101_0101; } // FOURTIMES
#[inline(never)] fn tenth_of(r: &mut [u32; 2], n: &u32) { r[0] = *n / 10; } // TENTHOF
#[inline(never)] fn apart(r: &mut [isize; 2], of: &[*const [u32; 3]; 2]) { r[0] = unsafe { of[1].offset_from(of[0]) }; } // APART
#[inline(never)] fn signed(s: &Sum) -> Row { Row { id: 1, n: s.all as i32 as u64 } } // SIGNED
#[inline(never)] extern "C" fn bump(key: u64) -> u64 { key + 1 } // BUMP
#[inline(never)] fn first(key: u64) -> u32 { key as u32 } // FIRST
#[inline(never)] fn upper(n: &u32) -> u32 { *n >> 8 } // UPPER
#[inline(never)] fn top(n: &u32) -> u16 { (*n >> 16) as u16 } // TOP
#[inline(never)] extern "C" fn second(p: Pair) -> u32 { p.hi } // SECOND
#[derive(Clone, Copy)] struct Ones { a: u16, b: u16, c: u32 }
const ONES: Ones = Ones { a: 9, b: 7, c: 300_000 };
#[inline(never)] fn of_ones(t: Ones) -> u32 { t.c } // OFONES
#[derive(Clone, Copy)] struct Halves { lo: u16, hi: u16 }
#[inline(never)] fn end_of(r: &std::ops::Range<u32>) -> u32 { r.end }
#[inline(never)] fn red_of(c: &Rgba) -> u8 { c.r }
#[inline(never)] fn green_of(c: &Rgba) -> u8 { c.g }
#[inline(never)] fn lo_of(h: &Halves) -> u16 { h.lo }
#[inline(never)] fn as_half(n: &u32) -> u16 { *n as u16 }
#[inline(never)] extern "C" fn upper_half(n: u64) -> u32 { (n >> 32) as u32 } // UPPERHALF
#[inline(never)] fn given_high(n: u32) -> u8 { (n >> 8) as u8 } // GIVENHIGH
#[inline(never)] fn shard(id: u64) -> u16 { (id >> 32) as u16 } // SHARD
#[inline(never)] fn shard_put(to: &mut (u8, u8), id: u64) { to.0 = (id >> 32) as u8; } // SHARDPUT
#[inline(never)] fn shard_let(to: &mut (u8, u32), id: u64) {
    let a = (id >> 32) as u8; // SHARDLET
    to.0 = a;
    to.1 = 9;
}
#[inline(never)] fn port_high(n: u16) -> u8 { (n >> 8) as u8 } // PORTHIGH
#[derive(Clone, Copy)] struct Deep { r: u16, g: u16, b: u16, a: u16 }
#[inline(never)] fn deep_of(c: &Deep) -> u16 { c.r }
#[inline(never)] fn put_halves(h: &mut [u16; 2], lo: &u64, hi: &u64) { h[0] = *lo as u16; pause(); h[1] = *hi as u16; }
#[inline(never)] fn keep_lo(to: &mut u16, h: [u16; 2]) { *to = h[0]; } // KEEPLO
static PAIR: Pair = Pair { lo: 4669, hi: 100 };
static LIMIT: u32 = 70_000;
static PALETTE: [Rgba; 2] = [Rgba { r: 9, g: 8, b: 6, a: 5 }, Rgba { r: 7, g: 1, b: 2, a: 3 }];
#[inline(never)] fn second_of_8(v: &[u8; 8]) -> u8 { v[1] }
#[inline(never)] fn half_of(n: u32) -> u16 { n as u16 } // HALFOF
#[repr(C)] #[derive(Clone, Copy)] struct Kind { kind: u8, sub: u8, n: u16 }
#[inline(never)] fn put_both(p: &mut Pair, lo: u64, hi: u64) { p.lo = lo as u32; pause(); p.hi = hi as u32; }
#[inline(never)] fn put_kind(k: &mut Kind, kind: u64, sub: u64, n: u64) { k.kind = kind as u8; pause(); k.sub = sub as u8; pause(); k.n = n as u16; }
#[inline(never)] extern "C" fn after_hi(p: Pair) -> u32 { p.hi + 1 } // LISTHI
#[inline(never)] fn after_upper(n: &u32) -> u32 { (*n >> 8) + 1 } // LISTREAL
#[inline(never)] extern "C" fn price_of(k: Kind) -> u64 { PRICES[usize::from(k.kind & 3)] * 3 } // IDXKIND
#[inline(never)] fn price_at(i: &usize) -> u64 { PRICES[*i] * 3 } // IDXWHOLE
#[inline(never)] fn less(a: &u32, b: &u32) -> u32 { a.wrapping_sub(*b) } // LESS
#[inline(never)] fn evened(n: u32) -> u32 { n & !3 } // EVENED
#[inline(never)] extern "C" fn evenlow(p: Pair) -> u32 { p.lo & !3 } // EVENLOW
#[inline(never)] fn code(p: &mut Parts, n: &u16) { let all = p as *mut Parts as *mut u64; unsafe { *all = (*n + 1) as u64 } } // CODE
#[inline(never)] fn rest(p: &mut Parts) { p.b = 2; p.c = 1; } // REST
#[inline(never)] fn status(p: &Parts) -> u16 { p.a } // STATUS
#[inline(never)] fn odd(n: &u32) -> u32 { *n | 1 } // ODD
#[inline(never)] fn cast(s: &Sum) -> Row { Row { id: 1, n: s.all as u32 as u64 } } // CAST
#[inline(never)] extern "C" fn wide(key: u64) -> u64 { key as u32 as u64 } // WIDE
#[inline(never)] fn argb(rgb: u32, a: u32) -> u32 { a << 24 | rgb } // ARGB
#[inline(never)] fn rgb(p: &u32) -> u32 { *p & 0xff_ffff } // RGB
#[inline(never)] fn length(h: &[u8; 4]) -> u32 { u32::from_be_bytes(*h) & 0xff_ffff } // LENGTH
#[inline(never)] fn total(v: &[u64]) -> u64 { v.iter().sum() } // TOTAL
#[inline(never)] fn cost(v: &[(u64, u64)]) -> u64 { v.iter().map(|(n, each)| n * each).sum() } // COST
#[inline(never)] fn mean(v: &[u64]) -> u64 { v.iter().sum::<u64>() / v.len() as u64 } // MEAN
#[inline(never)] fn again(n: u32) -> u32 { n + 1 } // AGAIN
#[inline(never)] fn parsed(s: &str) -> u32 { s.parse().unwrap() } // PARSED
#[inline(never)] fn price(kind: &usize, n: u64) -> u64 { PRICES[*kind] * n } // PRICE
#[inline(never)] fn above(n: &u64, v: &[u64]) -> u64 { *n + v[0] } // ABOVE
#[inline(never)] fn high(n: &u32) -> u16 { *n as u16 + 3 } // HIGH
#[inline(never)] fn lower(n: &u32) -> u16 { *n as u16 + 700 } // LOW
#[inline(never)] fn joined(v: &[u32; 2]) -> u32 { (high(&v[0]) as u32) << 16 | lower(&v[1]) as u32 } // JOINED
#[inline(never)] fn across(v: &[u32; 2]) -> u32 { ((high(&v[0]) as u32) << 16 | lower(&v[1]) as u32) >> 4 } // ACROSS
#[inline(never)] fn colour(r: u32, g: u32, b: u32) -> u32 { r << 16 | g << 8 | b } // COLOUR
#[inline(never)] fn green(v: &[u32; 3]) -> u32 {
    let of = colour(v[0], v[1], v[2]);
    (of >> 4) & 0xff // GREEN
}
#[inline(never)] fn held_one(a: u8, b: u8) -> u8 { a.wrapping_sub(b) } // HELDONE
#[cfg(debug_assertions)]
#[inline(never)] fn six_lines(a: u8, b: u8) -> u8 {
    let d = a.wrapping_sub(b); // SIXLESS
    d & 0x0f // SIXLINES
}
#[inline(never)] fn held_two(a: u16, b: u16) -> u16 { a.wrapping_sub(b) } // HELDTWO
#[inline(never)] fn held_four(a: u32, b: u32) -> u32 { a.wrapping_sub(b) } // HELDFOUR
#[inline(never)] fn held_below(a: i8, b: i8) -> i8 { a.wrapping_sub(b) } // HELDBELOW
#[inline(never)] fn held_sum(a: u32, b: u32) -> u32 { a + b } // HELDSUM
#[inline(never)] fn slot_of(n: u64, of: u64) -> u16 { (n % of) as u16 } // SLOTOF
#[inline(never)] fn slot_all(n: u32, of: u32) -> u32 { n % of } // SLOTALL
struct Written { tag: u32, all: u64 }
impl Written { #[inline(never)] fn low(&self) -> u16 { self.all as u16 } } // WRITTENLOW
struct Serial(u32);
#[inline(never)] fn serial(a: u32, b: u32) -> Serial { Serial(a * b) } // SERIAL
#[inline(never)] fn less_one(a: u8, b: u8) -> u8 { a.wrapping_sub(b) } // LESSBYONE
#[inline(never)] fn keeps_low(w: u32) -> u32 { w & 0xff } // KEEPSLOW
#[inline(never)] fn sum_up(a: u32, b: u32) -> u32 { a + b } // SUMUP
#[inline(never)] fn wrap_up(a: u16, b: u16) -> u16 { a.wrapping_add(b).wrapping_add(b) } // WRAPUP
struct Rgb(u32);
impl Rgb {
    #[inline(never)] fn new(r: u8, g: u8, b: u8) -> Rgb { Rgb((r as u32) << 16 | (g as u32) << 8 | b as u32) } // NEW
    #[inline(never)] fn blue(&self) -> u32 { self.0 & 0x7f } // BLUE
}
#[inline(never)] fn positive(v: &[u32; 2]) -> i64 { ((times(v[0], 3) << 12 | times(v[1], 7) << 6 | 5) >> 8) as u8 as i64 } // POSITIVE
#[inline(never)] fn wire(n: &u32, i: usize) -> u8 {
    let all = *n * 1000; // KILO
    let bytes = all.to_be_bytes(); // WIRE
    bytes[i] // WIRED
}
#[inline(never)] fn shrunk(n: &u32) -> i32 {
    let all = *n + 100; // HUNDRED
    all as i8 as i32 // SHRUNK
}
#[inline(never)] fn share(v: &[u64]) -> u64 {
    let (n, mut all) = (v.len() as u64, 0);
    for x in v { all += x; } // ADDED
    all / n // SHARE
}
#[inline(never)] fn aligned(n: usize) -> usize { (n + 7) & !7 } // ALIGNED
#[inline(never)] fn midpoint(a: u32, b: u32) -> u32 { (a + b) / 2 } // MIDPOINT
#[inline(never)] fn rotated(n: u32, by: u32) -> u32 { n.rotate_left(by) } // ROTATED
#[inline(never)] fn dotted(s: &str) -> u32 {
    let (mut all, mut n) = (0u32, 0u32);
    for c in s.bytes() { if c == b'.' { all = all << 8 | n; n = 0; } else { n = n * 10 + u32::from(c - b'0'); } }
    all << 8 | n // DOTTED
}
#[inline(never)] fn doubled(n: &u32) -> u32 { (*n + 3) * 257 } // DOUBLED
#[inline(never)] fn repeated(n: &u32) -> i32 { doubled(n) as u8 as i32 } // REPEATED
#[inline(never)] fn folded(n: &u32) -> u32 {
    let mut all = *n;
    for _ in 0..3 {
        all *= 3; // TRIPLE
        all += 7; // SEVEN
        all ^= 5; // FLIP
    }
    all - 1 // LESSONE
}
#[inline(never)] fn thrice(n: &u32) -> u32 {
    let one = n.rotate_left(1); // ONCE
    let two = one.rotate_left(1); // TWICE
    two.rotate_left(1) // THRICE
}
#[inline(never)] fn pages(n: u64) -> u64 { (n + 255) & !255 } // PAGES
#[inline(never)] fn carry(a: u32, b: u32) -> u32 { (a + b) >> 8 } // CARRY
#[inline(never)] fn leftover(all: u64, used: u64) -> u64 { all - used } // LEFTOVER
#[inline(never)] fn clear(n: u64, mask: u64) -> u64 { n & mask } // CLEAR
#[inline(never)] fn twofold(n: u64) -> u64 { ((n + 7) & !7) + (n & 7) } // TWOFOLD
static STEPS: [u64; 4] = [12, 13, 40, 8];
#[inline(never)] fn slot(k: &usize) -> u64 { (STEPS[*k] + 8) & !7 } // SLOT
#[inline(never)] fn masked8(k: &usize) -> u64 { STEPS[*k] & !7 } // MASKED8
#[inline(never)] fn split(all: u64, n: u64) -> u64 { all / n } // SPLIT
#[inline(never)] fn rot(c: u8, by: u8) -> u8 { (c - b'A' + by) % 16 + b'A' } // ROT
#[inline(never)] fn mix(a: &[u8; 2], b: &[u8; 2]) -> [u8; 2] { [a[0] ^ b[0], a[1] ^ b[1]] } // MIX
#[inline(never)] fn disc(p: u32) -> u32 { p - p / 10 } // DISC
#[inline(never)] fn later(n: u8) -> u8 { n.wrapping_add(7) } // LATER
#[inline(never)] fn eighth8(n: u8) -> u8 { n.wrapping_add(7) & !7 } // EIGHTH8
#[inline(never)] fn tenth(n: &i32) -> i32 { *n / 10 } // TENTH
#[inline(never)] fn long(v: &[i32; 2]) -> i64 { v[0] as i64 * v[1] as i64 } // LONG
#[inline(never)] fn under24(over: u32, x: u32) -> u32 { over << 24 | x & 0xff_ffff } // UNDER24
#[inline(never)] fn blue24(w: u32) -> u32 { w & 0xff } // BLUE24
#[inline(never)] fn mid24(w: u32) -> u32 { (w >> 4) & 0xff } // MID24
#[inline(never)] fn under12(over: u32, x: u32) -> u32 { over << 12 | x & 0xfff } // UNDER12
#[inline(never)] fn nib12(w: u32) -> u32 { w & 15 } // NIB12
#[inline(never)] fn wirehi(p: &u32, i: usize) -> u8 {
    let all = *p * 1000; // THOUSAND
    let t = all.to_be_bytes();
    t[i] >> 4 // WIREHI
}
#[inline(never)] fn wiretwo(p: &u32, i: usize) -> u16 {
    let all = *p * 1000; // THOUSANDS
    let t = all.to_be_bytes();
    u16::from_be_bytes([t[i], t[i + 1]]) // WIRETWO
}
#[inline(never)] fn high16(v: &[u32; 2]) -> u16 { v[0] as u16 + 3 } // HIGH16
#[inline(never)] fn low16(v: &[u32; 2]) -> u16 { v[1] as u16 + 700 } // LOW16
#[inline(never)] fn lastbe(v: &[u32; 2], i: usize) -> u8 {
    let w = (high16(v) as u32) << 16 | low16(v) as u32;
    let t = w.to_be_bytes();
    t[i] // LASTBE
}
#[inline(never)] fn lastle(v: &[u32; 2], i: usize) -> u8 {
    let w = (high16(v) as u32) << 16 | low16(v) as u32;
    let t = w.to_le_bytes();
    t[i] // LASTLE
}
#[inline(never)] fn high0(v: &[u32; 2]) -> u16 { v[0] as u16 }
#[inline(never)] fn under0(v: &[u32; 2]) -> u32 { (high0(v) as u32) << 16 | low16(v) as u32 }
// It stores something, so that the linker doesn't make one function of this and `blue24`.
#[inline(never)] fn low8of(w: u32, done: &mut u32) -> u32 {
    *done = 1;
    w as u8 as u32 // LOW8OF
}
#[inline(never)] fn lastle0(v: &[u32; 2], i: usize) -> u8 {
    let t = under0(v).to_le_bytes();
    t[i] // LASTLE0
}
#[inline(never)] fn lastbe0(v: &[u32; 2], i: usize) -> u8 {
    let t = under0(v).to_be_bytes();
    t[i] // LASTBE0
}
#[inline(never)] fn bluele(w: u32, i: usize) -> u8 {
    let t = w.to_le_bytes();
    t[i] // BLUELE
}
struct Framed { kind: u32, len_be: [u8; 4] }
#[inline(never)] fn framed(n: &u32, w: &mut Framed) {
    let all = *n * 1000; // WIRELEN
    w.len_be = all.to_be_bytes();
}
#[inline(never)] fn high32(v: &[u32; 2]) -> u32 { v[0] + 3 } // HIGH32
#[inline(never)] fn low32(v: &[u32; 2]) -> u32 { v[1] + 7000 } // LOW32
#[inline(never)] fn side32(v: &[u32; 2], to: &mut u64) { *to = (high32(v) as u64) << 32 | low32(v) as u64; }
#[inline(never)] fn counted(w: &u64) -> u64 {
    let s = *w + 5; // PLUS5
    s >> 12 // SHIFT12
}
#[inline(never)] fn round8(w: &u64) -> u64 { (*w + 7) & !7 } // ROUND8
#[inline(never)] fn spent(bal: u64, amt: u64) -> Option<u64> {
    if amt > bal { return None; } // ENOUGH
    let left = bal - amt; // LEFT
    Some(left)
}
struct Twins { a: u64, b: u64, first: u64, second: u64 }
#[inline(never)] fn twins(s: &mut Twins) {
    s.first = s.a * s.b; // TWIN1
    s.second = s.a * s.b; // TWIN2
}
#[inline(never)] fn put(to: &mut [u64; 8], i: usize, n: u64) { to[i] = n; }
#[inline(never)] fn tripled(from: &[u64; 5], to: &mut [u64; 8]) {
    for i in 0..from.len() { // STEPS
        let t = from[i] * 3; // INLOOP
        put(to, i, t);
    }
}
fn with_tax(n: u64, tax: u64) -> u64 { n ^ tax } // TAX
#[inline(never)] fn taxed(v: &[u64; 2]) -> u64 {
    with_tax(v[0], v[1]) // TAXED
}
#[inline(never)] fn exceeds(v: &[u64; 2]) -> u64 { u64::from(v[0] > v[1]) } // EXCEEDS
#[inline(never)] fn step16(n: i32) -> [i16; 3] { [9, (n * -72) as i16, 4] } // STEP16
#[inline(never)] fn upper16(d: [i16; 3]) -> u8 { (d[1] >> 8) as u8 } // UPPER16
#[inline(never)] fn quad(b: &[u8]) -> u32 { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) + 9 } // QUAD
#[inline(never)] fn ring(v: &[u32; 2]) -> u32 { (v[0] + v[1]) & 7 } // RING
#[inline(never)] fn middle3(v: &[u32; 2]) -> u32 { ((v[0] + v[1]) >> 3) & 7 } // MIDDLE3
struct Clipped { byte: i8, two: i16 }
#[inline(never)] fn clip8(c: &mut Clipped, v: &[i32; 2]) { c.byte = (v[0] + v[1]) as i8; } // CLIP8
#[inline(never)] fn clip16(c: &mut Clipped, v: &[i32; 2]) { c.two = (v[0] * v[1]) as i16; } // CLIP16
#[inline(never)] fn clip1(c: &mut Clipped, n: &i32) { c.byte = (*n * 3) as i8; } // CLIP1
#[inline(never)] fn clip8far(c: &mut Clipped, v: &[i32; 2]) {
    let s = v[0] + v[1]; // CLIPSUM
    black_box(0u8);
    c.byte = s as i8; // CLIPPUT
}
#[inline(never)] fn byte_of(c: &Clipped) -> i32 { c.byte as i32 }
#[inline(never)] fn two_of(c: &Clipped) -> i32 { c.two as i32 }
#[inline(never)] fn widened(n: i32) -> i64 { n as i64 } // WIDENED
#[inline(never)] fn ones(v: &[u32; 2]) -> u32 {
    let w = (high16(v) as u32) << 16 | low16(v) as u32;
    let t = w & !7 | 5;
    t >> 4 // ONES
}
// The count and what takes it out of the word in one function.
#[inline(never)] fn read_and_count(l: &mut Lock) -> u32 {
    l.state += 1 << 8; // ADDREAD
    (l.state >> 8) & 0xff // TAKEREAD
}
// Masks in a register, whose bits are cleared.
#[inline(never)] fn flags_off(v: &[u64; 2], m: u64) -> u64 {
    let s = v[0] + 2; // FLAGSUM
    s & !m // FLAGSOFF
}
#[inline(never)] fn align_to(v: &[u64; 2], to: u64) -> u64 {
    let s = v[1] + 24; // ALIGNSUM
    s & !(to - 1) // ALIGNTO
}
#[inline(never)] fn low_bits(v: &[u64; 2], bits: u32) -> u64 {
    let s = v[0] + 2; // LOWSUM
    s & ((1u64 << bits) - 1) // LOWBITS
}
#[inline(never)] fn add_to(state: u32, n: u32) -> u32 { state + (n << 8) } // ADDTO
#[inline(never)] fn or_to(state: u32, n: u32) -> u32 { state | n << 8 } // ORTO
#[inline(never)] fn xor_to(state: u32, n: u32) -> u32 { state ^ n << 8 } // XORTO
#[inline(never)] fn add_three(state: u32, n: u32) -> u32 { state + n * 0x300 } // ADDTHREE
#[inline(never)] fn add_ten(state: u32, n: u32) -> u32 { state + n * 0xa00 } // ADDTEN
#[inline(never)] fn readers(state: u32) -> u32 { (state >> 8) & 0xff } // READERS
// Sums that are too long for their member of a word, and one that is not.
#[inline(never)] fn set_day(w: &mut u32, v: &[u32; 2]) {
    let d = v[0] + v[1]; // DAYSUM
    *w = *w & !(31 << 3) | (d & 31) << 3; // DAYPUT
}
#[inline(never)] fn day_of(w: &u32) -> u32 { *w >> 3 & 31 } // DAYREAD
#[inline(never)] fn tinted(r: u32, g: u32, b: u32) -> u32 {
    let g = g * 3; // TINTSUM
    (r & 0xff) << 16 | (g & 0xff) << 8 | b & 0xff // TINT
}
#[inline(never)] fn tint_green(c: u32) -> u32 { c >> 8 & 0xff } // TINTREAD
#[inline(never)] fn put6(x: u32, y: u32) -> u32 {
    let sum = (x + y) & 63; // SUM6
    sum << 5 | x & 31 // PUT6
}
#[inline(never)] fn get6(w: u32) -> u32 { w >> 5 & 63 } // GET6
#[inline(never)] extern "C" fn hi_up(p: Pair) -> Pair { Pair { lo: p.lo, hi: p.hi + 1 } } // HIUP
#[inline(never)] extern "C" fn hi_long(p: Pair) -> u64 { p.hi as u64 } // HILONG
fn number_in<T: std::str::FromStr>(text: &str) -> T { let Ok(n) = black_box(text).parse() else { panic!("a number") }; println!("read"); n } // NUMBERIN
// A function that only hands on what another has cut.
#[cfg(debug_assertions)]
struct Ledger { written: u64, extra: u64 }
#[cfg(debug_assertions)]
struct Span { low: u16, high: u16 }
#[cfg(debug_assertions)]
struct Reading { mean: f32, count: u16 }
#[cfg(debug_assertions)]
#[inline(never)] fn halves_of(n: u32) -> (u16, u16) {
    ((n >> 16) as u16, n as u16) // HALVESOF
}
#[cfg(debug_assertions)]
impl Ledger {
    #[inline(never)] fn low(&self) -> u16 {
        self.written as u16 // HANDLOW
    }
    #[inline(never)] fn slot(&self) -> u16 {
        self.low() // HANDSLOT
    }
    #[inline(never)] fn low_sum(&self) -> u16 {
        (self.written + self.extra) as u16 // SUMLOW
    }
    #[inline(never)] fn whole_short(&self) -> (u32, u16) {
        let n = self.written as u32;
        (n, n as u16)
    }
    #[inline(never)] fn short(&self) -> u16 {
        self.whole_short().1 // HANDPAIR
    }
    #[inline(never)] fn checked(&self) -> (u32, bool) {
        (self.written as u32, self.extra == 0)
    }
    #[inline(never)] fn own_cut(&self) -> u16 {
        self.checked().0 as u16 // HANDOWN
    }
    #[inline(never)] fn whole(&self) -> u32 {
        self.written as u32
    }
    #[inline(never)] fn lower_half(&self) -> u16 {
        halves_of(self.whole()).1 // HANDHALF
    }
    #[inline(never)] fn mid_sum(&self) -> u16 {
        self.low_sum() // SUMMID
    }
    #[inline(never)] fn slot_sum(&self) -> u16 {
        self.mid_sum() // SUMSLOT
    }
    #[inline(never)] fn low_high(&self) -> (u16, u16) {
        (self.written as u16, self.extra as u16)
    }
    #[inline(never)] fn first(&self) -> u16 {
        self.low_high().0 // HANDFIRST
    }
    #[inline(never)] fn span(&self) -> Span {
        Span { low: self.written as u16, high: self.extra as u16 }
    }
    #[inline(never)] fn member(&self) -> u16 {
        self.span().low // HANDMEMBER
    }
    #[inline(never)] fn reading(&self) -> Reading {
        Reading { mean: self.extra as f32, count: self.written as u16 }
    }
    #[inline(never)] fn count(&self) -> u16 {
        self.reading().count // HANDCOUNT
    }
}
#[cfg(debug_assertions)]
#[inline(never)] fn ledger(sizes: &[u64]) -> Ledger {
    let mut l = Ledger { written: 0, extra: black_box(5) };
    for size in sizes {
        l.written += size; // HANDFILL
    }
    l
}
#[inline(never)] fn twice_low(n: u32) -> u8 { let b = n as u8; b << 1 ^ 5 } // TWICELOW
#[inline(never)] extern "C" fn hi_low(p: Pair) -> u16 { p.lo as u16 } // HILOW
#[inline(never)] fn double_cut(n: u32) -> u8 { let b = n as u8; b << 1 } // DOUBLECUT
#[inline(never)] fn not_cut(n: u32) -> u8 { let b = n as u8; !b } // NOTCUT
#[inline(never)] fn wrap_cut(n: u32) -> u8 { let b = n as u8; b.wrapping_mul(2) } // WRAPCUT
struct Keep { low: u8 }
#[inline(never)] fn long_let(n: u32) -> u8 { let low = n as u8; let m = n << 1; black_box(&low); m as u8 } // LONGLET
#[inline(never)] fn times_b(n: u32) -> u8 { let b = n as u8; b * 2 } // TIMESB
#[inline(never)] fn plus_b(n: u32) -> u8 { let b = n as u8; b + 1 } // PLUSB
#[inline(never)] fn minus_b(n: u32) -> u8 { let b = n as u8; b - 1 } // MINUSB
#[inline(never)] fn half_b(n: u32) -> u8 { let b = n as u8; b / 2 } // HALFB
#[inline(never)] fn one_b(n: u32) -> u8 { (n as u8) + 1 } // ONEB
#[inline(never)] fn sixteen_b(n: u32) -> u16 { n as u16 + 1 } // SIXTEENB
struct Meter { level: u8, doubled: u8 }
#[inline(never)] fn field_b(n: u32) -> u8 { let mut m = Meter { level: 0, doubled: 0 }; m.level = n as u8; m.doubled = m.level * 2; black_box(&m).doubled } // FIELDB
#[inline(never)] fn call_b(n: u32) -> u8 { let b = n as u8; let k = black_box(n + 7); let r = b * 2; black_box(k); r } // CALLB
#[inline(never)] fn flip_cut(n: u32) -> u8 { let b = n as u8; b ^ 0xff } // FLIPCUT
#[inline(never)] fn low_600(n: u32) -> u8 { (n << 1) as u8 } // LOW600
#[inline(never)] fn thrice_cut(n: u32) -> u8 { let b = n as u8; b * 3 } // THRICECUT
#[inline(never)] fn run_on(a: u16, k: u16, n: u32) -> u16 { let mut s = a; for _ in 0..n { s = s.wrapping_add(k); } s } // RUNON
#[inline(never)] fn three_of(a: u16, b: u16, c: u16) -> u16 { a.wrapping_add(b).wrapping_add(c) } // THREEOF
#[inline(never)] fn shl_by(n: u32, k: u32) -> u8 { let b = n as u8; b << (k & 7) } // SHLBY
#[inline(never)] fn xor_two(n: u32, m: u32) -> u8 { let b = n as u8; let c = m as u8; b ^ c } // XORTWO
#[inline(never)] fn or_two(n: u32, m: u32) -> u8 { let b = n as u8; let c = m as u8; b | c } // ORTWO
#[inline(never)] fn bic_two(n: u32, m: u32) -> u8 { let b = n as u8; let c = m as u8; c & !b } // BICTWO
#[inline(never)] fn eon_two(n: u32, m: u32) -> u8 { let b = n as u8; let c = m as u8; b ^ !c } // EONTWO
#[inline(never)] fn choose_b(n: u32, f: bool) -> u8 { let b = n as u8; if f { b + 1 } else { b } } // CHOOSEB
#[inline(never)] fn choose_not(n: u32, f: bool) -> u8 { let b = n as u8; if f { !b } else { b } } // CHOOSENOT
#[inline(never)] fn add_two(n: u32, m: u32) -> u8 { let b = n as u8; let c = m as u8; b.wrapping_add(c) } // ADDTWO
#[inline(never)] fn mul_two(n: u32, m: u32) -> u8 { let b = n as u8; let c = m as u8; b.wrapping_mul(c) } // MULTWO
#[inline(never)] fn rem_77(n: u32) -> u8 { (n % 77) as u8 } // REM77
#[inline(never)] fn seven_cut(n: u32) -> u8 { let b = n as u8; b.wrapping_mul(7) } // SEVENCUT
#[inline(never)] fn rot_cut(n: u32) -> u8 { let b = n as u8; b.rotate_left(1) } // ROTCUT
#[inline(never)] fn pack_cut(n: u32, m: u32) -> u8 { let b = n as u8; let c = m as u8; b | (c << 4) } // PACKEDCUT
#[inline(never)] fn quarter_cut(a: u32, b: u32) -> u8 { ((a + b) / 4) as u8 } // QUARTERCUT
#[inline(never)] fn share_cut(n: u32, of: u32) -> u8 { (n / of) as u8 } // SHARECUT
#[inline(never)] fn tenth_cut(n: u32) -> u8 { (n / 10) as u8 } // TENTHCUT
#[inline(never)] fn next_if(n: u32, m: u32) -> u8 { let b = n as u8; if m > 10 { b.wrapping_add(1) } else { b } } // NEXTIF
#[inline(never)] fn nib_sum(b: u8, c: u8) -> u8 { b.wrapping_add(c << 4) } // NIBSUM
#[inline(never)] fn nib_wide(a: u32, b: u32) -> u8 { (a + (b << 4)) as u8 } // NIBWIDE
#[inline(never)] fn cell_of(y: u16, w: u16, x: u16) -> u16 { y.wrapping_mul(w).wrapping_add(x) } // CELLOF
#[inline(never)] fn hash_on(h: u16) -> u16 { (h << 5).wrapping_add(h) } // HASHON
#[inline(never)] fn sum_mixed(a: u8, b: u8, c: u8) -> u8 { a.wrapping_add(c).wrapping_add(b) } // SUMMIXED
#[inline(never)] fn sum_factored(a: u16, b: u16, c: u16) -> u16 { a.wrapping_mul(b).wrapping_add(a.wrapping_mul(c)) } // SUMFACTORED
#[inline(never)] fn sum_three(a: u8, b: u8, c: u8) -> u8 { a.wrapping_add(b).wrapping_add(c) } // SUMTHREE
#[inline(never)] fn sum_looped(a: u16, k: u16, n: u32) -> u16 { let mut s = a; for _ in 0..n { s = s.wrapping_add(k); } s } // SUMLOOPED
#[inline(never)] fn shift_whole(n: u32) -> u8 { let mut r = Keep { low: 0 }; r.low = n as u8; let m = n << 1; black_box(&r.low); m as u8 } // SHIFTWHOLE
#[derive(Clone, Copy)] struct Small { a: i8, b: i8, c: i16 }
#[inline(never)] fn small(v: &[i32; 2]) -> Small { Small { a: v[0] as i8, b: (v[0] + v[1]) as i8, c: v[1] as i16 } } // SMALL
#[inline(never)] fn next_64(raw: &u64, by: &u64) -> u64 { raw + by } // NEXT64
#[inline(never)] fn down_64(n: u64) -> u32 { (n - n % 4) as u32 } // DOWN64
#[inline(never)] fn rest_64(n: u64) -> u32 { (n % 1000) as u32 } // REST64
#[inline(never)] fn rest_500(n: u64) -> u32 { (n % 1000 % 500) as u32 } // REST500
#[inline(never)] fn next_below(raw: &i64, by: &i32) -> i64 { raw - i64::from(*by) } // NEXTBELOW
#[inline(never)] fn down_below(n: i64) -> i32 { (n - n % 4) as i32 } // DOWNBELOW
#[inline(never)] fn less_64(n: u64, by: &u64) -> u32 { ((n - by) % 1000) as u32 } // LESS64
#[repr(C)] #[derive(Clone, Copy)] struct TwoIn64 { n: u32, up: u32 }
#[inline(never)] extern "C" fn two_in_64(n: u32, up: u32) -> TwoIn64 { TwoIn64 { n, up } } // TWOIN64
#[inline(never)] extern "C" fn less_up(mut s: TwoIn64) -> TwoIn64 { s.up -= 1; s } // LESSUP
#[inline(never)] extern "C" fn whole_64(s: TwoIn64) -> u32 { (unsafe { std::mem::transmute::<TwoIn64, u64>(s) } % 1000) as u32 } // WHOLE64
#[inline(never)] extern "C" fn whole_8(s: TwoIn64) -> u64 { (unsafe { std::mem::transmute::<TwoIn64, u64>(s) }) % 1000 } // WHOLE8
#[inline(never)] fn once_64(n: u64, by: &u64) -> u32 { (n / by) as u32 } // ONCE64
#[inline(never)] fn plus_64(n: u64, by: &u64) -> u32 { (n + by) as u32 } // PLUS64
#[inline(never)] fn times_64(n: u64, by: &u64) -> u32 { (n * by) as u32 } // TIMES64
#[inline(never)] fn or_64(n: u64, by: &u64) -> u32 { (n | by) as u32 } // OR64
#[inline(never)] fn shift_64(n: u64, by: &u64) -> u32 { (n >> by) as u32 } // SHIFT64
#[inline(never)] fn mid_below(a: &i32, b: &i32) -> i32 { a.midpoint(*b) } // MIDBELOW
#[inline(never)] fn is_the_middle(n: i32) { let n = black_box(n); pause(); assert_eq!(n, 5, "the middle"); }
#[inline(never)] fn port_read(p: &(u16, u16)) -> u8 { (p.1 >> 8) as u8 } // PORTREAD
#[inline(never)] fn port_put(p: &mut (u16, u16), v: &[u32; 2]) { p.1 = (v[0] + v[1]) as u16; } // PORTPUT
#[inline(never)] fn fixed_32(a: &i32, b: &i32) -> i32 { ((i64::from(*a) * i64::from(*b)) >> 16) as i32 } // FIXED32
#[inline(never)] fn fixed_16(a: &i16, b: &i16) -> i16 { ((i32::from(*a) * i32::from(*b)) >> 8) as i16 } // FIXED16
#[inline(never)] fn hash_16(h: &u32) -> u16 { (h >> 16) as u16 } // HASH16
#[inline(never)] fn hash_8(h: &u32) -> u8 { (h >> 16) as u8 } // HASH8
#[inline(never)] fn half_word(a: &u64, b: &u64) -> i32 { ((a + b) >> 1) as i32 } // HALFWORD
#[inline(never)] fn by_k(a: &i64) -> i32 { (a / 1000) as i32 } // BYK
#[inline(never)] fn by_ten(a: &i64) -> i32 { (a / 10) as i32 } // BYTEN
#[inline(never)] fn by_stored(m: &mut i32, a: &i64) { *m = (a / 1000) as i32 } // BYSTORED
#[inline(never)] fn read_up(n: u32) -> u32 { n << 16 >> 24 } // READUP
#[inline(never)] fn read_signed(n: u32) -> i32 { (n << 16) as i32 >> 20 } // READSIGNED
#[inline(never)] fn by_short(a: &i64) -> i16 { (a / 1000) as i16 } // BYSHORT
#[inline(never)] fn by_dur(m: &mut i32, now: &i64, then: &i64) { *m = ((now - then) / 1000) as i32 } // BYDUR
#[inline(never)] fn by_whole(q: &mut i64, a: &i64) { *q = a / 1000 } // BYWHOLE
#[inline(never)] fn by_unsigned(a: &u64) -> u32 { (a / 1000) as u32 } // BYUNSIGNED
#[inline(never)] fn by_quarter(a: &i64) -> i32 { (a / 4) as i32 } // BYQUARTER
#[inline(never)] fn by_plus1(a: &i64) -> i32 { ((a >> 3) + 1) as i32 } // BYPLUS1
#[inline(never)] fn by_rem(a: &i64) -> i32 { (a % 1000) as i32 } // BYREM
#[inline(never)] fn udiv_k(a: &u64) -> u32 { (a / 1000) as u32 } // UDIVK
#[inline(never)] fn udiv_us(a: &u64) -> u32 { (a / 1_000_000) as u32 } // UDIVUS
#[inline(never)] fn udiv_day(a: &u64) -> u32 { (a / 24) as u32 } // UDIVDAY
#[inline(never)] fn udiv_hour(a: &u64) -> u32 { (a / (60 * 60 * 1000)) as u32 } // UDIVHOUR
#[inline(never)] fn udiv_ten(a: &u64) -> u32 { (a / 10) as u32 } // UDIVTEN
#[inline(never)] fn udiv_32(a: &u32) -> u32 { a / 14 } // UDIV32
#[inline(never)] fn upre_32000(a: &u64) -> u32 { (a / 32_000) as u32 } // UPRE32000
#[inline(never)] fn upre_458752(a: &u64) -> u32 { (a / 458_752) as u32 } // UPRE458752
#[inline(never)] fn upre_1792_w(a: &u32) -> u32 { a / 1792 } // UPRE1792W
#[inline(never)] fn upre_own(a: &u32) -> u32 { (a >> 8) / 3 } // UPREOWN
#[inline(never)] fn udiv_later(t: &u64, base: &u32) -> u32 {
    let ms = *t / 1000; // UDIVLATER1
    (ms as u32) * 60 + base // UDIVLATER2
}
#[repr(C)] struct UdivPair { a: u32, b: u32 }
#[inline(never)] fn udiv_field(p: UdivPair) -> u32 { p.b / 10 + (p.a & 0) } // UDIVFIELD
#[inline(never)] fn fnv_of(bytes: &[u8]) -> u32 { bytes.iter().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(*b)).wrapping_mul(16_777_619)) } // FNV
#[inline(never)] fn fnv_by(bytes: &[u8], len: i32) -> u32 { let (mut h, mut i) = (0x811c_9dc5u32, 0i32); while i < len { h = (h ^ u32::from(bytes[i as usize])).wrapping_mul(16_777_619); i += 1; } h } // FNVINT
#[inline(never)] fn adler_of(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for byte in bytes { a = (a + u32::from(*byte)) % 65_521; b = (b + a) % 65_521; }
    b << 16 | a // ADLER
}
#[inline(never)] fn either_of(v: &[u32; 2]) -> u32 { v[0] ^ v[1] } // EITHEROF
#[inline(never)] fn low_of_hash(hash: &u32) -> u16 { *hash as u16 } // FNVLOW
#[inline(never)] fn is_either(n: u32) { let n = black_box(n); assert_eq!(n, 5, "either"); }
#[inline(never)] fn is_the_sum(n: u32) { let n = black_box(n); assert_eq!(n, 5, "the sum"); }
#[inline(never)] fn eighths(b: &[u8; 4]) -> u16 { (u16::from_be_bytes([b[2], b[3]]) & 0x1fff) * 8 } // EIGHTHS
#[inline(never)] fn timed(v: &[u32; 2]) -> u32 { v[0] * v[1] } // TIMED
#[inline(never)] fn size10(kind: u32, n: u32) -> u32 { kind << 10 | n & 0x3ff } // SIZE10
#[inline(never)] fn size12(kind: u32, n: u32) -> u32 { kind << 12 | n & 0xfff } // SIZE12
#[inline(never)] fn size9(kind: u32, n: u32) -> u32 { kind << 9 | n } // SIZE9
#[inline(never)] fn size_low(w: u32) -> u32 { w & 0xff } // SIZELOW
#[inline(never)] fn small_b(s: Small) -> i32 { s.b as i32 } // SMALLB
#[inline(never)] fn small_ref(s: &Small) -> i32 { s.b as i32 } // SMALLREF
extern "C" { fn c_triple0(s: *mut u32); fn c_id0(s: *const u32) -> u32; fn c_triple2(s: *mut u32); fn c_id2(s: *const u32) -> u32; }
extern "C" { fn c_sizes0(s: *mut u32, v: *const u32); fn c_after0(s: *const u32) -> u32; fn c_sizes2(s: *mut u32, v: *const u32); fn c_after2(s: *const u32) -> u32; }
extern "C" { fn c_triplec0(s: *mut u32); fn c_c0(s: *const u32) -> u32; fn c_triplec2(s: *mut u32); fn c_c2(s: *const u32) -> u32; }
extern "C" { fn c_midtimes0(s: *mut u32, n: u32); fn c_midtimes2(s: *mut u32, n: u32); fn c_midid0(s: *const u32) -> u32; fn c_midid2(s: *const u32) -> u32; }
extern "C" { fn c_wideput0(s: *mut u32, id: u32, len: u32); fn c_wideput2(s: *mut u32, id: u32, len: u32); fn c_widesum0(s: *mut u32); fn c_widesum2(s: *mut u32); fn c_wideid0(s: *const u32) -> u32; fn c_wideid2(s: *const u32) -> u32; }
extern "C" { fn c_midread0(s: *const u32, n: u32) -> u32; fn c_midread2(s: *const u32, n: u32) -> u32; fn c_next240(s: *const u32) -> u32; fn c_next242(s: *const u32) -> u32; }
extern "C" { fn c_bigread0(s: *const u64, n: u32) -> u32; fn c_bigread2(s: *const u64, n: u32) -> u32; }
extern "C" { fn c_passes0(v: *const u16) -> u32; fn c_passes2(v: *const u16) -> u32; }
extern "C" { fn c_passboth0(v: *const u16, rest: *mut u32) -> u32; fn c_passboth2(v: *const u16, rest: *mut u32) -> u32; }
extern "C" { fn c_bits0(s: *mut u32, x: u32, y: u32); fn c_bit60(s: *const u32) -> u32; fn c_bits2(s: *mut u32, x: u32, y: u32); fn c_bit62(s: *const u32) -> u32; }
#[inline(never)] fn rounded(n: &u32) -> u32 {
    let a = *n + 7; // ROUND1
    let b = a & !7; // ROUND2
    let c = b * 2; // ROUND3
    c + 1 // ROUND4
}
#[inline(never)] fn undone(n: &u32) -> u32 {
    let a = *n + 1; // UNDO1
    let b = black_box(a) - 1; // UNDO2
    b * 2 // UNDO3
}
#[inline(never)] fn shifted3(p: &u32) -> u32 {
    let a = *p + 3; // SHR1
    let b = a >> 1; // SHR2
    b + 1 // SHR3
}
#[inline(never)] fn cast3(p: &u32) -> i32 {
    let n = *p + 100; // CAST1
    let m = n as i8 as i32; // CAST2
    m * 2 // CAST3
}
#[inline(never)] fn div3(p: &u32) -> u32 {
    let a = *p + 30; // DIV1
    let b = a / 10; // DIV2
    b + 7 // DIV3
}
#[inline(never)] fn sum3(n: &u32) -> u32 {
    let a = *n * 3; // SUM1
    let s: u32 = [3, 4, a].iter().sum(); // SUM2
    s * 2 // SUM3
}
#[inline(never)] fn even3(n: &u32) -> u32 {
    let a = *n & !7; // EVEN1
    let b = a + 1; // EVEN2
    b * 2 // EVEN3
}
#[inline(never)] fn roundup1(n: &u32) -> u32 {
    let a = *n + 7; // ROUNDUP1
    let b = a & !7; // ROUNDUP2
    b + 1 // ROUNDUP3
}
#[inline(never)] fn roundup8(n: &u32) -> u32 {
    let a = *n + 7; // ROUNDUP8
    a & !7 // ROUNDUP9
}
#[inline(never)] fn forked3(n: &u32) -> u32 {
    let a = *n & 0xff; // FORKED1
    let b = *n + a; // FORKED2
    b + 1 // FORKED3
}
#[inline(never)] fn halved3(n: u32) -> u32 {
    let a = n & 15; // HALVED1
    let b = n >> 4; // HALVED2
    a + b // HALVED3
}
#[inline(never)] fn halfup8(n: &u64) -> u32 {
    let a = *n + 5; // HALFUP1
    (a as u32) & !7 // HALFUP2
}
#[inline(never)] fn halfneg(n: &i64) -> u32 {
    let a = *n / 3; // HALFNEG1
    (a as u32) & !7 // HALFNEG2
}
#[inline(never)] fn unsigned3(n: i8) -> u32 {
    let a = n as u8 as u32; // UNSIGNED1
    let b = a + 7; // UNSIGNED2
    b * 2 // UNSIGNED3
}
#[inline(never)] fn masked3(n: &u32) -> u32 {
    let a = *n & 0xff; // MASKED1
    let b = a + 1; // MASKED2
    b * 3 // MASKED3
}
#[inline(never)] fn narrow3(n: u32) -> u32 {
    let a = n as u8; // NARROW1
    let b = a as u32 + 1; // NARROW2
    b * 2 // NARROW3
}
#[inline(never)] fn narrow64(n: u64) -> u32 {
    let a = n as u32; // NARROW641
    let b = a + 5; // NARROW642
    b * 2 // NARROW643
}
#[inline(never)] fn longer(v: &[i32; 2]) -> i64 {
    let a = v[0] + v[1]; // LONGER1
    a as i64 // LONGER2
}
#[inline(never)] fn sumup8(v: &[u32; 2]) -> u32 {
    let a = v[0] + v[1]; // SUMUP8
    a & !7 // SUMUP9
}
#[inline(never)] fn pack8(r: u8, g: u8, b: u8) -> u32 { (r as u32) << 16 | (g as u32) << 8 | b as u32 } // PACK8
#[inline(never)] fn next8(rgb: u32) -> u32 { (rgb >> 8 & 0xff) + 1 } // NEXT8
#[inline(never)] fn backward(b: &[u8; 4]) -> u32 { u32::from_be_bytes([b[3], b[2], b[1], b[0]]) } // BACKWARD
struct Peer { family: u16, port: u16 }
#[inline(never)] fn port2(v: &[u32; 2]) -> u16 { (v[0] + v[1]) as u16 } // PORT2
#[inline(never)] fn port1(v: &[u32; 2]) -> u16 { (v[0] + 1) as u16 } // PORT1
#[inline(never)] fn to_wire(p: &mut Peer, port: u16) { p.port = port.to_be(); } // TOWIRE
#[inline(never)] fn from_wire(p: &Peer) -> u16 { u16::from_be(p.port) } // FROMWIRE
#[inline(never)] fn fragment(p: &Peer) -> u16 {
    let all = u16::from_be(p.port);
    all & 0x1fff // FRAGMENT
}
#[inline(never)] fn low_port(p: &Peer) -> u16 { u16::from_be(p.port) & 0xff } // LOWPORT
#[inline(never)] fn raw_port(p: &Peer) -> u16 { p.port >> 12 } // RAWPORT
#[inline(never)] fn ten_port(p: &Peer) -> u16 { u16::from_be(p.port) & 0x3ff } // TENPORT
#[derive(Clone, Copy)] struct Wire { kind: u8, port: [u8; 2], len: u8 }
#[inline(never)] fn put_be2(b: &mut [u8; 2], n: u16) { *b = n.to_be_bytes(); } // PUTBE2
#[inline(never)] fn put_be8(b: &mut [u8; 8], n: u64) { *b = n.to_be_bytes(); } // PUTBE8
#[inline(never)] fn put_port(w: &mut Wire, n: u16) { w.port = n.to_be_bytes(); } // PUTPORT
#[inline(never)] fn top_be2(b: &[u8; 2]) -> u32 { u32::from(u16::from_be_bytes(*b) >> 11) } // TOPBE2
#[inline(never)] fn top_be8(b: &[u8; 8]) -> u32 { (u64::from_be_bytes(*b) >> 59) as u32 } // TOPBE8
#[inline(never)] fn top_port(w: &Wire) -> u32 { u32::from(u16::from_be_bytes(w.port) >> 11) } // TOPPORT
#[inline(never)] fn low_of_long(r: &mut [u32; 2], n: u64) { r[0] = u32::from(n as u8); r[1] = 19; } // LOWOFLONG
#[derive(Clone, Copy)] struct Rgba { r: u8, g: u8, b: u8, a: u8 }
impl Rgba {
    #[inline(never)] fn brighter(self) -> u32 {
        let b = self.b.saturating_mul(2); // BRIGHTER
        u32::from(self.r) << 16 | u32::from(self.g) << 8 | u32::from(b) // RGBWORD
    }
}
#[inline(never)] fn darker(p: Rgba) -> u8 { p.r - 10 } // DARKER
#[inline(never)] fn less300(p: Rgba) -> i32 { p.r as i32 - 300 } // LESS300
#[inline(never)] fn next_host(ip: [u8; 4], by: u8) -> u32 {
    let last = ip[3] + by; // HOSTADD
    u32::from_be_bytes([ip[0], ip[1], ip[2], last]) // HOSTWORD
}
#[inline(never)] fn words4(v: &[u32; 2]) -> u32 { (v[0] + 3) / v[1] } // WORDS4
#[inline(never)] fn flags2(v: &[u32; 2]) -> u32 { v[0] + v[1] }
#[inline(never)] fn put_words(b: &mut [u8; 2], words: u32, flags: u32) { *b = ((words << 12 | flags) as u16).to_be_bytes(); }
#[inline(never)] fn top_words(b: &[u8; 2]) -> u16 { u16::from_be_bytes(*b) >> 12 } // TOPWORDS
#[inline(never)] fn quad_words(b: &[u8; 2]) -> u32 { u32::from(b[0] >> 4) * 4 } // QUADWORDS
#[inline(never)] fn keep_short(r: &mut Kinds, n: u8) {
    pause();
    r.all = u32::from(n); // KEEPSHORT
}
#[inline(never)] fn sum_kept(v: &[u8; 3]) -> u32 {
    let sum = v[0].wrapping_add(v[1]).wrapping_add(v[2]); // SUMBYTES
    pause();
    u32::from(sum) // SUMWIDE
}
#[inline(never)] fn byte_kept(r: &mut Kinds, a: u32, b: u32) {
    let k = (a * 2 + b) as u8; // BYTEKEPT
    pause();
    r.kind = k; // KEPTPUT
}
#[inline(never)] fn next_sum(r: &mut Kinds, v: &[u32; 2]) {
    let k = (v[0] + v[1]) as u8; // NEXTSUM
    r.kind = k; // NEXTPUT
}
#[inline(never)] fn next_wide(r: &mut Kinds, v: &[u32; 2]) {
    let k = (v[0] + v[1]) as u8; // NEXTBYTE
    r.all = u32::from(k); // NEXTWIDE
}
#[inline(never)] extern "C" fn c_ret(v: &[u32; 2]) -> u8 {
    (v[0] + v[1]) as u8 // CRET
} // CRETEND
#[inline(never)] extern "C" fn c_par(n: u32) -> u8 {
    n as u8 // CPAR
} // CPAREND
#[inline(never)] fn low_of_64(all: &mut u64, n: u64) -> u32 {
    let t = n * 7 + 1; // SEVEN64
    *all = t;
    t as u32 // LOWOF64
}
#[inline(never)] fn slot_64(r: &mut Kinds, h: u64) { r.all = (h & 0x7ff) as u32; } // SLOT64
#[inline(never)] fn slot_32(r: &mut Kinds, h: u64) {
    let k = h as u32; // SLOTCAST
    r.all = k & 0xfff; // SLOT32
}
#[inline(never)] fn kept_long(r: &mut Kinds, h: u64) {
    pause();
    r.all = u32::from(h as u16); // KEPTLONG
}
#[inline(never)] fn parsed_64(s: &str) -> u64 { black_box(s).parse().unwrap() }
#[inline(never)] fn parsed_32(s: &str) -> u32 { black_box(s).parse().unwrap() }
#[inline(never)] fn ret_64(r: &mut Kinds, s: &str) {
    let h = parsed_64(s);
    r.all = (h & 0xffff) as u32; // RET64
}
#[inline(never)] fn kept_32(r: &mut Kinds, s: &str) {
    let n = parsed_32(s);
    pause();
    r.all = u32::from(n as u8); // KEPT32
}
#[inline(never)] fn wide_byte(r: &mut Kinds, n: u8) {
    r.kind = 7;
    r.all = u32::from(n); // TAILPUT
}
#[inline(never)] fn tail_wide(r: &mut Kinds, n: u32) {
    r.tag = 9;
    wide_byte(r, n as u8) // TAILCUT
}
#[inline(never)] fn low_byte(r: &mut Kinds, n: u32) {
    r.kind = 11;
    r.all = u32::from(n as u8); // TAILLOW
}
#[inline(never)] fn tail_low(r: &mut Kinds, n: u32, k: u8) {
    r.tag = u16::from(k);
    low_byte(r, n)
}
#[inline(never)] fn kept_sum(r: &mut Kinds, v: &[u32; 2]) {
    let k = (v[0] + v[1]) as u8; // KEPTCUT
    pause();
    r.all = u32::from(k); // KEPTSUMPUT
}
#[inline(never)] fn whole_next(r: &mut Kinds, v: &[u32; 2]) {
    let t = v[0] + v[1]; // WHOLESUM
    r.all = t;
    let k = t as u8; // WHOLECAST
    r.kind = k; // WHOLEPUT
}
#[inline(never)] fn hi_next(r: &mut Kinds, n: u32) {
    let hi = (n >> 8) as u8; // HICAST
    r.kind = hi; // HIPUT
}
#[inline(never)] fn first_of_2(r: &mut Kinds, t: [u8; 2]) { r.all = u32::from(t[0]); r.tag = 7; } // FIRSTOF2
#[inline(never)] fn net_price(base: u32, long: bool, log: &mut Vec<u32>) -> u32 {
    let full = base * 3; // FULLPRICE
    let net;
    if long {
        log.push(1);
        net = full - 7; // NETLONG
    } else {
        log.push(2);
        net = full - 7; // NETSHORT
    }
    net
}
#[inline(never)] fn half_if(n: &u32) -> u32 {
    let m = *n + 1; // HALFIF1
    if m > 100 { m / 2 } else { m } // HALFIF2
}
#[inline(never)] fn put_pair(b: &mut [u8; 2], n: u16) { b[0] = (n >> 8) as u8; b[1] = n as u8; }
#[inline(never)] fn put_apart(b: &mut [u8; 2], n: u16) {
    b[0] = black_box((n >> 8) as u8); // PAIRHIGH
    b[1] = black_box(n as u8); // PAIRLOW
}
#[inline(never)] fn pack_kind(n: u32, kind: u32) -> u32 {
    let b = black_box(n) as u8; // PACKCUT
    let wide = u32::from(b); // PACKWIDE
    kind << 8 | wide // PACKKIND
}
#[inline(never)] fn pack_low(w: u32) -> u32 { w & 0xff } // PACKLOW
#[inline(never)] fn times12(x: &u32, k: u32) -> u32 { *x * k } // TIMES12
#[inline(never)] fn put_low12(w: &mut u32, n: u32) { *w = *w & !0xfff | n & 0xfff } // PUTLOW12
#[inline(never)] fn low_four(w: &u32) -> u32 { *w & 15 } // LOWFOUR
#[inline(never)] fn low_eight(w: &u32) -> u8 { *w as u8 } // LOWEIGHT
#[inline(never)] fn net2(b: &[u8; 2]) -> u16 { u16::from_be_bytes(*b) } // NET2
#[inline(never)] fn net4(b: &[u8; 4]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) } // NET4
#[inline(never)] fn put_other(b: &mut [u8; 2], n: u8) { b[0] = n; } // PUTOTHER
#[inline(never)] fn read_twice(b: &mut [u8; 2]) -> u16 {
    let high = black_box(b[0]);
    put_other(b, 17); // the byte that was there
    let low = black_box(b[1]);
    u16::from_be_bytes([high, low]) // READTWICE
}
#[inline(never)] fn read_and_take(b: &mut [u8; 2]) -> u16 {
    let high = black_box(std::mem::take(&mut b[0])); // TAKEHIGH
    let low = black_box(std::mem::take(&mut b[1])); // TAKELOW
    u16::from_be_bytes([high, low]) // READANDTAKE
}
#[inline(never)] fn in_pieces(pieces: &[usize]) -> [u8; 4] {
    use std::io::{Read, Write};
    let (mut from, mut to) = std::os::unix::net::UnixStream::pair().unwrap();
    from.write_all(&black_box(70_300u32).to_be_bytes()).unwrap();
    let (mut b, mut at) = ([0u8; 4], 0); // ZEROED
    for n in pieces { to.read_exact(&mut b[at..at + n]).unwrap(); at += n; }
    b
}
#[inline(never)] fn pair2(b: &[u8; 2]) -> u16 { (b[0] as u16) << 8 | b[1] as u16 } // PAIR2
struct Packet { kind: u32, len: u32, word: u32 }
#[inline(never)] fn turn_put(p: &mut Packet, n: u32) { p.word = n.to_be(); } // TURNPUT
#[inline(never)] fn turn_back(p: &Packet) -> u32 { u32::from_be(p.word) } // TURNBACK
#[inline(never)] fn turn_high(n: u32) -> u8 { (n >> 24) as u8 } // TURNHIGH
#[inline(never)] fn turn_low(n: u32) -> u8 { n as u8 } // TURNLOW
#[inline(never)] fn product4(v: &[u32; 2]) -> u32 { v[0] * 3 + v[1] } // PRODUCT4
#[inline(never)] fn wire_last(n: &u32) -> u32 { u32::from_be(*n) & 0xff } // WIRELAST
#[inline(never)] fn wire_high(n: &u32) -> u16 { (u32::from_be(*n) >> 16) as u16 } // WIREHIGH
#[inline(never)] fn wire_low(n: &u32) -> u16 { u32::from_be(*n) as u16 } // WIRELOW
#[inline(never)] fn wire_13(n: &u32) -> u16 { u32::from_be(*n) as u16 & 0x1fff } // WIRE13
#[inline(never)] fn wire_11(n: &u32) -> u16 { u32::from_be(*n) as u16 & 0x7ff } // WIRE11
#[inline(never)] fn flagged(v: &[u16; 2]) -> u16 { v[0].wrapping_add(v[1]) } // FLAGGED
#[inline(never)] fn without_flags(n: &u16) -> u16 { *n & 0x1fff } // WITHOUTFLAGS
#[inline(never)] fn mode_k(a: u32, b: u32) -> u32 { a + b } // MODEK
#[inline(never)] fn owner_k(n: u16) -> u16 { (n >> 6) & 7 } // OWNERK
#[inline(never)] fn year_k(n: u16) -> u16 { n >> 9 } // YEARK
#[inline(never)] fn flag_k(n: u16) -> u16 { n & 0xff } // FLAGK
#[inline(never)] fn sign_k(n: u32) -> i32 { n as i8 as i32 } // SIGNK
#[inline(never)] fn sign_wide(n: i8) -> i32 { n as i32 } // SIGNWIDE
#[inline(never)] fn back_k(n: u32) -> u32 { let s = black_box(n as i8 as i32); s as u8 as u32 } // SIGNBACK
#[inline(never)] fn make_w(a: u32, b: u32) -> u32 { a + b } // MAKEW
#[inline(never)] fn byte_w(n: u32) -> u32 { (n >> 8) & 0xff } // BYTEW
#[inline(never)] fn octet_w(n: u32) -> u32 { ((n >> 16 & 255) as u8).into() } // OCTETW
#[inline(never)] fn inner_w(n: u32) -> u32 { ((n >> 4) & 0xfff) & 0xff } // INNERW
#[inline(never)] fn wraps_8(a: u8, b: u8) -> u8 { a.wrapping_add(b) } // WRAPS8
#[inline(never)] fn wraps_16(a: u16, b: u16) -> u16 { a.wrapping_mul(b) } // WRAPS16
#[inline(never)] fn check_8(v: &[u8]) -> u8 {
    let mut sum = 0u8;
    for b in v { sum = sum.wrapping_add(*b); } // CHECK8
    sum
}
#[inline(never)] fn mode_ki(a: u32) -> u32 { a + 448 } // MODEKI
#[inline(never)] fn under_16(a: u16, b: u16) -> u16 { a.wrapping_sub(b) } // UNDER16
#[inline(never)] fn less_32(a: i32, b: i32) -> i32 { a - b } // LESS32
#[inline(never)] fn below_16(a: i16, b: i16) -> i16 { a.wrapping_add(b) } // BELOW16
#[inline(never)] fn under_16_more(a: u16, b: u16) -> u16 { a.wrapping_sub(b).wrapping_add(5) } // UNDER16MORE
#[inline(never)] fn below_16_more(a: i16, b: i16) -> i16 { a.wrapping_add(b).wrapping_add(5) } // BELOW16MORE
#[inline(never)] fn put_k(to: &mut u16, n: u32) -> u32 {
    *to = n as u16;
    n - 456 // PUTK
}
#[inline(never)] fn lower_16(n: u32) -> u16 { n as u16 + 700 } // LOWER16
#[inline(never)] fn next_16(n: u32) -> u16 { n as u16 + 1 } // NEXT16
#[inline(never)] fn cast_sum(a: u32, b: u32) -> u16 { (a + b) as u16 + 700 } // CASTSUM
#[inline(never)] fn below_64(a: u64, b: u64) -> u64 { a.wrapping_sub(b) } // BELOW64
#[inline(never)] fn below_i64(v: &[i64; 3]) -> i64 { v[0].wrapping_sub(v[1]).wrapping_sub(v[2]) } // BELOWI64
#[inline(never)] fn low_half(n: u64) -> u32 { n as u32 } // BELOWCUT
struct Kept { kind: u8, half: u16 }
#[inline(never)] fn ones_8(r: &mut Kept, a: i32, b: i32) {
    let d = a.wrapping_sub(b); // ONES8
    r.kind = d as u8; // ONES8CUT
}
#[inline(never)] fn ones_16(r: &mut Kept, a: i32, b: i32) {
    let d = a.wrapping_sub(b); // ONES16
    r.half = d as u16; // ONES16CUT
}
#[inline(never)] fn dec_8(a: u8, b: u8) -> u8 { a.wrapping_sub(b) } // DEC8
#[inline(never)] fn neg_sum(v: &[i16; 3]) -> i16 { v[0].wrapping_add(v[1]).wrapping_add(v[2]) } // NEGSUM
#[inline(never)] fn big_8(a: u8) -> u8 { a.wrapping_add(200) } // BIG8
#[inline(never)] fn xor_16(x: u16, y: u16) -> u8 { x as u8 ^ y as u8 } // XOR16
#[inline(never)] fn or_16(x: u16, y: u16) -> u8 { x as u8 | y as u8 } // OR16
#[inline(never)] fn xor_all(x: u32, y: u32) -> u32 { x ^ y } // XORALL
#[inline(never)] fn low_of(w: u32) -> u32 { w & 0xff } // LOWOF
#[inline(never)] fn long_shift(n: &u64) -> u32 {
    let t = *n * 4096; // LONGSHIFT
    t as u32 // SHIFTLOW
}
#[inline(never)] fn by_wide(n: u32, w: &u16) -> u32 { n * u32::from(*w) } // BYWIDE
#[inline(never)] fn low_both(a: u32, b: u32) -> u8 { (a as u8).wrapping_add(b as u8) } // LOWBOTH
#[inline(never)] fn shift_plus(c: u32) -> u32 { (c >> 16) + 1 } // SHIFTPLUS
#[inline(never)] fn third_2(v: Three) -> Three { let c = v.c.wrapping_add(1); Three { c, ..v } } // THIRD2
#[inline(never)] fn third_of(v: Three) -> u32 { u32::from(v.c) } // THIRDOF
#[derive(Clone, Copy)] struct Three { a: u8, b: u8, c: u8 }
#[inline(never)] fn low_and(a: u32, b: u8) -> u8 { a as u8 + b } // LOWAND
#[inline(never)] fn pages2(n: u32) -> u32 {
    let a = n + 255; // PAGES1
    a & !255 // PAGES2
}
#[inline(never)] fn text_numbers(text: &str) -> Vec<u32> { text.split('-').map(|n| n.parse().unwrap()).collect() }
#[inline(never)] fn packed3(text: &str) -> u32 {
    let of: Vec<u32> = text.split('-').map(|n| n.parse().unwrap()).collect();
    of[0] << 9 | of[1] << 5 | of[2] // PACKED3
}
#[inline(never)] fn month(date: u32) -> u32 { (date >> 5) & 7 } // MONTH
#[inline(never)] fn packed_day(d: &[u32; 3]) -> u32 { d[0] << 9 | d[1] << 5 | d[2] } // PACKEDDAY
#[inline(never)] fn packed_next(d: &[u32; 3]) -> u32 { d[0] << 9 | (d[1] + 1) << 5 | d[2] } // PACKEDNEXT
#[inline(never)] fn next_month(date: &mut u32) { *date += 32; } // NEXTMONTH
#[inline(never)] fn whole_month(date: u32) -> u32 { (date >> 5) & 15 } // WHOLEMONTH
struct Lock { state: u32, other: u32 }
impl Lock {
    #[inline(never)] fn read(&mut self) { self.state += 1 << 8; } // LOCKREAD
    #[inline(never)] fn count(&self) -> u32 { (self.state >> 8) & 0xff } // LOCKED
}
#[inline(never)] fn strides(v: &(u32, i32, i32)) -> i64 { v.0 as i64 + v.1 as i64 * v.2 as i64 } // STRIDES
#[inline(never)] fn strides2(v: &(u32, i32, i32)) -> i64 { v.0 as i64 - v.1 as i64 * v.2 as i64 } // STRIDES2
#[inline(never)] fn tenths8(n: u8) -> i32 { i32::from(n) / 10 } // TENTHS8
#[inline(never)] fn percent8(n: u8) -> i32 { i32::from(n) * 100 / 255 } // PERCENT8
#[inline(never)] fn tenths16(n: u16) -> i32 { (i32::from(n) + 1) / 10 } // TENTHS16
#[inline(never)] fn angle16(h: i32) -> u16 { (h + 360) as u16 } // ANGLE16
#[cfg(debug_assertions)]
struct Gauge { start: u64, end: u64, long: i64, sum: u32, offset: u32, small: u32, all: u32 }
#[cfg(debug_assertions)]
extern "C" { fn c_lowplus0(n: *const u32) -> u32; fn c_intplus0(n: *const i64) -> i32; }
#[cfg(debug_assertions)]
impl Gauge {
    #[inline(never)] fn raw(&self) -> u8 { (self.sum + self.offset) as u8 } // GAUGERAW
    #[inline(never)] fn cut(&self) -> u8 { self.raw() + 5 } // GAUGECUT
    #[inline(never)] fn wrap(&self) -> u16 { ((self.sum + self.offset) as u16).wrapping_add(5) } // GAUGEWRAP
    #[inline(never)] fn span(&self) -> u32 { (self.end - self.start) as u32 } // GAUGESPAN
    #[inline(never)] fn bytes(&self) -> u32 { let b = self.sum.to_le_bytes(); u32::from(b[0]) + u32::from(b[1]) }
    #[inline(never)] fn joined(&self) -> u32 { let b = self.sum.to_le_bytes(); u32::from(b[0]) + (u32::from(b[1]) << 8) + 1 }
    #[inline(never)] fn whole(&self) -> u32 { let b = self.all.to_le_bytes(); u32::from(b[0]) + (u32::from(b[1]) << 8) + (u32::from(b[2]) << 16) + (u32::from(b[3]) << 24) + 1 }
    #[inline(never)] fn turned(&self) -> u32 { let b = (self.offset as u16).to_le_bytes(); u32::from(b[1]) + (u32::from(b[0]) << 8) + 1 }
    #[inline(never)] fn masked(&self) -> u32 { (self.sum & 0xff) * 3 }
    #[inline(never)] fn low(&self) -> u32 { u32::from(self.sum as u8) + 7 }
    #[inline(never)] fn third(&self) -> u8 { self.sum as u8 / 3 }
    #[inline(never)] fn signed(&self) -> i32 { i32::from(self.sum as i8) + 7 }
    #[inline(never)] fn upper(&self) -> u32 { (self.sum >> 8 & 0xff) + 7 }
    #[inline(never)] fn both(&self) -> u8 { (self.sum as u8).wrapping_add(self.offset as u8) }
    #[inline(never)] fn small(&self) -> u32 { u32::from(self.small as u8) + 1 }
}
/// Parsed without a system call after it.
#[cfg(debug_assertions)]
#[inline(never)] fn num_of<T: std::str::FromStr>(text: &str) -> T { let Ok(n) = black_box(text).parse() else { panic!("a number") }; n }
#[inline(never)] fn wrapped8(step: i32) -> u8 { (step + 256) as u8 } // WRAPPED8
#[inline(never)] fn turn2(t: [u32; 2]) -> u32 { t[0].rotate_left(5) ^ t[1] } // TURN2
#[inline(never)] fn turn17(x: u32) -> u32 { (x << 17) | (x >> 15) } // TURN17
#[inline(never)] fn turn33(x: u64) -> u64 { (x << 33) | (x >> 31) } // TURN33
#[inline(never)] fn packed20(v: &[u32; 3]) -> u32 { v[0] & 15 | (v[1] & 255) << 4 | v[2] << 12 } // PACKED20
#[inline(never)] fn mixed3(w: u32) -> u32 { (w & 15) ^ (w >> 4 & 255) ^ (w >> 12) } // MIXED3
#[inline(never)] fn apart2(v: &[u64; 2]) -> u64 { v[0] - v[1] } // APART2
#[inline(never)] fn apart4(v: &[u32; 3]) -> u32 { v[0] - v[1] - v[2] } // APART4
#[inline(never)] fn quarter(all: u64) -> u64 { all / 4 } // QUARTER
#[inline(never)] fn lastone(all: u64) -> u8 { all as u8 }
struct Kinds { all: u32, tag: u16, kind: u8 }
#[inline(never)] fn turned_round(r: &mut Kinds, x: u32) {
    let t = !x; // TURNEDROUND
    r.kind = t as u8; // TURNEDCUT
}
#[inline(never)] fn xor_const(r: &mut Kinds, x: u32) {
    let t = x ^ 0x1234; // XORCONST
    r.kind = t as u8; // XORCUT
}
#[inline(never)] fn add_const(r: &mut Kinds, x: u32) {
    let t = x + 1000;
    r.kind = t as u8; // ADDCUT
}
#[inline(never)] fn text_cut(r: &mut Kinds, text: &str) {
    let x: u32 = text.parse().unwrap();
    let t = x + 1000; // TEXTADD
    r.kind = t as u8; // TEXTCUT
}
#[inline(never)] fn add_chain(r: &mut Kinds, x: u32, y: &u32) {
    let t = (x + 1000) * *y;
    r.kind = t as u8; // CHAINCUT
}
#[inline(never)] fn add_loop(r: &mut Kinds, v: &[u8]) {
    let mut s = 0u32;
    for b in v { s = (s ^ u32::from(*b)).wrapping_add(u32::from(*b)); }
    r.kind = s as u8; // LOOPCUT
}
#[inline(never)] fn xor_wait(r: &mut Kinds, x: u32) {
    let t = x ^ 0x1234;
    println!("waits");
    r.kind = t as u8; // WAITCUT
}
#[inline(never)] fn add_wait(r: &mut Kinds, x: u32) {
    let t = x + 1000;
    println!("waits too");
    r.kind = t as u8; // ADDWAITCUT
}
#[inline(never)] fn add_kept(r: &mut Kinds, x: u32) {
    r.all = x + 1000; // ADDKEPT
    r.kind = r.all as u8;
}
#[inline(never)] fn add_back(x: u32) -> u32 { x + 1000 } // ADDBACK
#[inline(never)] fn mid_16(r: &mut Kinds, a: u16, b: u16) {
    let t = a.wrapping_mul(b); // MIDMUL
    r.kind = (t >> 4) as u8; // MIDCUT
}
static WAITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0); // a call that counts stays before the println
#[inline(never)] fn wide_wait(a: u8, b: u8, c: u8) -> u32 { WAITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst); u32::from(a) + u32::from(b) + u32::from(c) } // WIDEWAIT
#[inline(never)] fn wait_low(n: u32) -> u32 { n & 0xff } // WAITLOW
#[inline(never)] fn sum_19(a: u32, b: u32) -> u8 { (a + b * 19) as u8 } // SUM19
#[inline(never)] fn put_given(n: u8) { let n = black_box(n); pause(); assert_eq!(n, 99, "the byte"); } // PUTGIVEN
#[inline(never)] fn put_whole(n: u32) { let b = n as u8; let n = black_box(b); pause(); assert_eq!(n, 98, "the byte"); } // PUTWHOLE
#[inline(never)] fn sum_21(a: u32, b: u32) -> u32 { a + b * 21 } // SUM21
#[inline(never)] fn wait_16(a: i16, b: i16) -> i16 { a + b * 2 + 204 }
#[inline(never)] fn one_line(out: &mut Vec<u8>, a: i32, b: i32) { out.push((a - b) as u8); } // ONELINE
#[inline(never)] fn cut_then_print(v: &[u32; 2]) -> u8 { (v[0] + v[1] + 5) as u8 }
#[inline(never)] fn whole_then_print(v: &[u32; 2]) -> u32 { v[0] + v[1] + 7 }
#[inline(never)] fn cut_then_call(v: &[u32; 2]) -> u8 { (v[0] + v[1] + 17) as u8 }
#[inline(never)] fn whole_then_call(v: &[u32; 2]) -> u32 { v[0] + v[1] + 19 }
#[inline(never)] fn call_on(n: &u32) -> u32 { *n * 5 + 2 }
#[inline(never)] fn drift_by(out: &mut Vec<u8>, now: i32, expected: i32) { out.push((now - expected) as u8); } // DRIFTBY
#[inline(never)] fn sgn_sum(o: &mut Vec<i8>, a: i32, b: i32) { o.push((a + b) as i8); } // SGNSUM
#[inline(never)] fn sgn_mul(o: &mut Vec<i8>, a: i32, b: i32) { o.push((a * b) as i8); } // SGNMUL
struct SgnEight { seed: u16, hash: u16, a: u8, by: i8 }
#[inline(never)] fn sgn_seeded(s: &mut SgnEight) { s.hash = s.seed + 1000; }
#[inline(never)] fn sgn_taken(s: &mut SgnEight) { s.a = (s.hash >> 5) as u8; } // SGNTAKEN
#[inline(never)] fn sgn_eight(s: &mut SgnEight) { s.by = s.a.wrapping_add(10) as i8; } // SGNEIGHT
struct SgnMid { from: i32, to: i32, half: u32 }
#[inline(never)] fn sgn_mid(s: &mut SgnMid) { s.half = (s.to - s.from) as u32 / 2; } // SGNMID
struct SgnSpan { from: isize, to: isize, half: usize }
#[inline(never)] fn sgn_span(s: &mut SgnSpan) { s.half = (s.to - s.from) as usize / 2; } // SGNSPAN
#[inline(never)] fn sgn_lit(s: &mut SgnMid) {
    let from = -70_000;
    s.half = (s.to - from) as u32 / 2; // SGNLIT
}
struct SgnLap { then: u32, now: u32, laps: i32 }
#[inline(never)] fn sgn_lap(s: &mut SgnLap) { s.laps = s.now.wrapping_sub(s.then) as i32 / 7; } // SGNLAP
struct SgnStep { base: usize, step: isize, at: usize }
#[inline(never)] fn sgn_step(s: &mut SgnStep) { s.at = (s.base as isize + s.step) as usize; } // SGNSTEP
struct SgnOwed { balance: i64, paid: i64, left: u64 }
#[inline(never)] fn sgn_owed(s: &mut SgnOwed) { s.left = (s.balance + s.paid) as u64; } // SGNOWED
struct SgnHash { hash: u64, by: i64 }
#[inline(never)] fn sgn_hash(s: &mut SgnHash) { s.by = (s.hash - 1000) as i64; } // SGNHASH
#[inline(never)] fn sgn_div(o: &mut Vec<u8>, a: i32, b: i32) { o.push((a / b) as u8); } // SGNDIV
#[inline(never)] fn sgn_rem(o: &mut Vec<u8>, a: i32, b: i32) { o.push((a % b) as u8); } // SGNREM
#[inline(never)] fn sgn_shr(o: &mut Vec<u8>, a: i32, b: i32) { o.push((a >> b) as u8); } // SGNSHR
#[inline(never)] fn sgn_sensor(o: &mut Vec<u8>, a: i32, b: i32) { o.push((a - b) as u8); } // SGNSENSOR
#[inline(never)] fn sgn_is(n: i32, right: i32) { let n = black_box(n); pause(); assert_eq!(n, right, "the number"); }
struct SgnCounter { previous: u32, current: u32, delta: i32 }
#[inline(never)] fn sgn_count(c: &mut SgnCounter) { c.delta = (c.current - c.previous) as i32; } // SGNCOUNT
struct SgnFew { seed: u16, raw: u16, a: i16, by: i16 }
#[inline(never)] fn sgn_raw(s: &mut SgnFew) { s.raw = s.seed + 2796; } // SGNRAW
#[inline(never)] fn sgn_widen(s: &mut SgnFew) { s.a = ((s.raw << 4) as i16) >> 4; } // SGNWIDEN
#[inline(never)] fn sgn_few(s: &mut SgnFew) { s.by = s.a.wrapping_sub(100); } // SGNFEW
#[inline(never)] fn sgn_less(o: &mut i32, a: i32, b: i32) { *o = a - b; }
#[inline(never)] fn sgn_first(c: &mut SgnCounter) { c.current = c.previous + 23; } // SGNFIRST
#[inline(never)] fn sgn_next(c: &mut SgnCounter) { c.delta = (c.current + 7) as i32; } // SGNNEXT
#[inline(never)] fn sgn_slot(n: &u32) -> i64 {
    let slot = (*n % 1000) as i32; // SGNSLOT
    i64::from(slot)
}
#[inline(never)] fn sgn_pcm(raw: &u16) -> i64 { i64::from((*raw ^ 0x8000) as i16) } // SGNPCM
#[inline(never)] fn sgn_halves(v: &[i16; 2]) -> i32 { i32::from(v[0] >> 2) + i32::from(v[1] >> 1) } // SGNHALVES
#[inline(never)] fn sgn_both(v: &[i16; 2]) -> u32 {
    let n = v[0];
    let near = i32::from(n.wrapping_add(v[1])) as u32;
    u32::from(n as u16) / near // SGNBOTH
}
extern "C" { fn c_twelve0(n: *const u32) -> i64; fn c_twelve2(n: *const u32) -> i64; }
#[inline(never)] fn sgn_page(n: &i32) -> u32 { (*n & 0xfff) as u32 + 1 } // SGNPAGE
#[inline(never)] fn sgn_kind(n: &i32) -> u32 { ((*n >> 4) & 0xfff) as u32 + 1 } // SGNKIND
struct SgnLead { a: i32, b: i32, by: u32 }
#[inline(never)] fn sgn_lead(l: &mut SgnLead) { l.by = (l.a - l.b) as u32; } // SGNLEAD
struct SgnShort { now: u16, before: u16, by: i16 }
#[inline(never)] fn sgn_short(s: &mut SgnShort) { s.by = s.now.wrapping_sub(s.before) as i16; } // SGNSHORT
#[inline(never)] fn right_cut(v: &[u64; 2]) -> u16 { (v[0] % v[1]) as u16 } // RIGHTCUT
// An optimising compiler has one call for several asserts of `main`, and then nothing says what this one expected.
#[inline(never)] fn check(n: u64, right: u64) { let n = black_box(n); pause(); assert_eq!(n, right, "the number") } // CHECKED
struct Header { len: u16, id: u32 }
#[inline(never)] fn again2(n: u32) -> u32 { n.wrapping_add(1) } // AGAIN2
struct Signed { byte: i8, two: i16 }
#[inline(never)] fn byte_of_sum(s: &mut Signed, v: &[i32; 2]) { s.byte = (v[0] + v[1]) as i8; } // BYTEOF
// A number of 4 bytes that is made longer with its sign, and whose upper half is read.
struct Seek { off: i64, base: i32 }
#[inline(never)] fn seek_make(v: &[i32; 2]) -> i32 { v[0] - v[1] } // SEEKMAKE
#[inline(never)] fn seek_keep(s: &mut Seek, n: i32) { s.base = n; } // SEEKKEEP
#[inline(never)] fn seek_widen(s: &mut Seek) { s.off = s.base as i64; } // SEEKWIDEN
#[inline(never)] fn seek_split(s: &Seek) -> [u32; 2] { [(s.off >> 32) as u32, s.off as u32] } // SEEKSPLIT
#[inline(never)] fn short_text(text: &str) -> u16 { let Ok(n) = black_box(text).parse() else { panic!("a number") }; pause(); n }
#[inline(never)] fn from_text(text: &str) -> i32 { let Ok(n) = black_box(text).parse() else { panic!("a number") }; pause(); n }
extern "C" { fn c_addback2(x: u32) -> u32; }
extern "C" { fn c_plusb0(n: u32) -> u32; }
extern "C" { fn c_minus0(b: *const u8) -> i32; fn c_minus2(b: *const u8) -> i32; fn c_minusover0(b: *const u8) -> i32; fn c_minusover2(b: *const u8) -> i32; fn c_signed0(n: i32) -> i32; fn c_signed2(n: i32) -> i32; }
struct Lap { start: u64, end: u64 }
#[inline(never)] fn lap(l: &Lap) -> u32 { (l.end - l.start) as u32 } // ENDSTART
struct LapBelow { end: i64, start: i64 }
#[inline(never)] fn lap_below(l: &LapBelow) -> i32 { (l.end - l.start) as i32 } // ENDBELOW
struct Hashed { hash: u64, seed: u64, size: u64 }
#[inline(never)] fn hash_tag(h: &Hashed) -> u8 { (h.hash ^ h.seed) as u8 } // HASHTAG
#[inline(never)] fn hash_sum(h: &Hashed) -> u16 { h.hash.wrapping_add(h.size) as u16 } // HASHSUM
#[inline(never)] fn hash_slot(h: &Hashed) -> u32 { (h.hash.wrapping_add(h.seed) & 63) as u32 } // HASHSLOT
#[inline(never)] fn hash_bits(h: &Hashed) -> u8 { (h.hash >> 4) as u8 } // HASHBITS
#[inline(never)] fn hash_less(h: &Hashed) -> u32 { (h.hash - h.seed) as u32 } // HASHLESS
#[inline(never)] fn array_less(i: usize, j: usize) -> u32 {
    let v = [number_in::<u64>("1769000000123"), number_in("1769000000000"), number_in("5000000300"), number_in("97")]; black_box(&v); pause();
    (v[i] - v[j]) as u32 // ARRAYLESS
}
#[inline(never)] fn low_8l(v: &[u64; 2]) -> u8 { v[0].wrapping_sub(v[1]) as u8 } // LOW8L
#[inline(never)] fn one_32(a: &u32, b: &u32) -> u32 { a.wrapping_sub(*b) } // ONE32
#[inline(never)] fn in_pair(b: &u32, p: &Pair) -> u32 { p.lo.wrapping_sub(*b) } // INPAIR
#[inline(never)] fn both_of_pair(p: &Pair) -> u32 { p.lo.wrapping_sub(p.hi) } // BOTHOFPAIR
#[inline(never)] fn bytes_8(b: &[u8; 8]) -> u8 { b[0] ^ b[4] } // BYTES8
#[inline(never)] fn sum_32(a: i32, b: i32) -> i32 { a + b } // SUM32
extern "C" { fn c_waitcut0(out: *mut u8, v: *const u32); fn c_waitcut2(out: *mut u8, v: *const u32); }
extern "C" { fn c_bare0(x: u32) -> u32; fn c_bare2(x: u32) -> u32; }
extern "C" { fn c_blocks0(n: *const u64) -> u32; fn c_blocks2(n: *const u64) -> u32; }
extern "C" { fn c_blocknext0(n: *const u64) -> u32; fn c_blocknext2(n: *const u64) -> u32; }
extern "C" { fn c_byte0(p: *mut i8, x: i32, y: i32); fn c_byte2(p: *mut i8, x: i32, y: i32); }
#[repr(C)] struct Addr { family: u16, port: u16, ip: u32 }
extern "C" {
    fn c_next0(p: *const u16) -> u16; fn c_plus0(p: *const u16) -> u16; fn c_size0(p: *const u32) -> u16; fn c_fill0(a: *mut Addr, port: u16); fn c_port0(a: *const Addr) -> u16; fn c_raw0(a: *const Addr) -> u16;
    fn c_next2(p: *const u16) -> u16; fn c_plus2(p: *const u16) -> u16; fn c_size2(p: *const u32) -> u16; fn c_fill2(a: *mut Addr, port: u16); fn c_port2(a: *const Addr) -> u16; fn c_raw2(a: *const Addr) -> u16;
}
#[inline(never)] fn lowest(h: &mut Header) { h.len = u16::from(h.len as u8); } // LOWEST
static PRICES: [u64; 4] = [30, 41, 85, 12];
static PACKS: [u32; 3] = [257, 515, 772];
#[inline(never)] fn packed(kind: &usize) -> u32 { (black_box(PACKS[*kind]) & 0xff) * 3 } // PACKED

/// The functions of c/cuts_c.c that take a word of members and another number, each with the two.
macro_rules! came {
    ($($words:expr, $by:expr => $($name:ident)*;)*) => {
        extern "C" { $($(fn $name(s: *const u32, n: *const u32) -> u32;)*)* }
        type Came = unsafe extern "C" fn(*const u32, *const u32) -> u32;
        fn came(mode: &str) -> Option<(Came, u64, u32)> {
            match mode { $($(stringify!($name) => Some(($name, $words, $by)),)*)* _ => None }
        }
    };
}
came! {
    1000 << 16 | 300 << 4 | 7, 3 => c_usedmid0 c_usedmid2 c_takenkept0 c_takenkept2 c_takenmid0 c_takenmid2 c_twomem0 c_twomem2;
    1_000_003 << 38 | 300 << 26 | 7, 3 => c_usedbig0 c_usedbig2;
    1_000_003 << 12 | 300, 3 => c_usedseg0 c_usedseg2 c_takenlow0 c_takenlow2 c_takencast0 c_takencast2;
    1_000_003 << 12 | 300, 20 => c_hashmid0 c_hashmid2 c_hashcast0 c_hashcast2 c_hashkept0 c_hashkept2 c_held0 c_held2 c_maskmid0 c_maskmid2 c_lowkept0 c_lowkept2 c_tablekept0 c_tablekept2;
    1_000_003 << 12 | 300, 5 => c_eorkept0 c_eorkept2 c_upkept0 c_upkept2 c_eorheld0 c_eorheld2 c_upheld0 c_upheld2;
    1234 << 20 | 300 << 8 | 7, 5 => c_shiftkept0 c_shiftkept2;
    300, 20 => c_hashword0 c_hashword2 c_upword0 c_upword2 c_upthree0 c_upthree2;
    100, 5 => c_quadbyte0 c_quadbyte2;
    300, 5 => c_pairlow0 c_pairlow2 c_pairhigh0 c_pairhigh2 c_bitshigh0 c_bitshigh2 c_bitsboth0 c_bitsboth2 c_bitslow0 c_bitslow2;
    3, 5 => c_bytehigh0 c_bytehigh2 c_bytelow0 c_bytelow2;
    300 << 8 | 7, 3 => c_belowadd0 c_belowadd2;
    5 << 16 | 300, 3 => c_hiadd0 c_hiadd2 c_hisub0 c_hisub2 c_twostores0 c_twostores2;
    1_000_003 << 12 | 300, 2 => c_shiftreg0 c_shiftreg2;
    62_500 << 16 | 300, 3 => c_halfmul0 c_halfmul2 c_half30 c_half32;
    62_500 << 16 | 300, 2500 << 16 | 9 => c_halfsum0 c_halfsum2;
    1_000_003 << 8 | 50, 3 => c_kind30 c_kind32;
    100, 100 => c_mix0 c_mix2;
    200, 100 => c_nibsum0 c_nibsum2;
    300, 5 => c_cellof0 c_cellof2;
}

#[inline(never)] fn sum_in_4(a: u8, b: u8) -> u32 { u32::from(a) + u32::from(b) } // SUMIN4
#[inline(never)] fn low_of_4(w: u32) -> u32 { w & 0xff } // LOWOF4
#[inline(never)] fn byte_by_let(w: u32) -> u32 {
    let c = w as u8; // BYLET
    pause();
    u32::from(c)
}
#[inline(never)] fn byte_by_from(w: u32) -> u32 {
    let n = u32::from(w as u8); // BYFROM
    pause();
    n
}
#[inline(never)] fn byte_in_tuple(w: u32) -> u32 {
    let t = (3u8, w as u8); // BYTUP
    pause();
    u32::from(t.1) + u32::from(t.0) - 3
}
#[inline(never)] fn byte_twice(w: u32, on: bool) -> u32 {
    let mut c = w as u8;
    if black_box(on) {
        c = w as u8; // BYTETWICE
    }
    u32::from(*black_box(&mut c))
}
#[inline(never)] fn byte_returned(w: u32) -> u8 {
    (w + 1000) as u8 // BYRET
}
// kindtwo, parsetwo: 44, the low byte of 70700, which was the upper half of a product and a number parsed from text. In optimised code the line of the cut is a neighbour's (ds20).
struct OfId { a: u8, id: u64 }
#[inline(never)] fn kind_two(id: u64) -> u8 {
    let hi = (id >> 32) as u32; // NOTKIND
    hi as u8 // CUTKIND
}
#[inline(never)] fn parse_two(s: &str) -> u8 {
    let n: u32 = s.parse().unwrap(); // PARSEKIND
    n as u8 // CUTPARSE
}
#[inline(never)] fn made_id(v: &[u64; 2]) -> u64 {
    v[0] * v[1] // MADEID
}

// Results of comparisons and selects (ds31).
#[derive(Clone, Copy, PartialEq)] struct Two { a: u16, b: u16 }
#[inline(never)] fn cmp_equal(a: u32, b: u32) -> bool {
    a == b // CMPEQUAL
}
#[inline(never)] fn cmp_less(a: u32, b: u32) -> bool {
    a < b // CMPLESS
}
#[inline(never)] fn cmp_adult(age: u32) -> bool {
    age >= 18 // CMPADULT
}
#[inline(never)] fn cmp_allowed(age: u32, member: bool) -> bool {
    let old = age >= 18;
    old && member // CMPALLOWED
}
#[inline(never)] fn cmp_within(a: u32) -> bool {
    let low = a > 10; // CMPLOW
    let high = a < 90; // CMPHIGH
    low && high // CMPBOTH
}
#[inline(never)] fn cmp_grade(points: u32) -> u32 {
    if points > 80 { // CMPGRADE80
        1
    } else if points > 60 { // CMPGRADE60
        2
    } else {
        3 // CMPGRADE3
    }
}
#[inline(never)] fn cmp_bigger(a: u32, b: u32) -> u32 {
    if a > b { // CMPIF
        a // CMPTHEN
    } else {
        b // CMPELSE
    }
}
#[inline(never)] fn cmp_cap(a: u32) -> u32 {
    let most = 255;
    a.min(most) // CMPCAP
}
#[inline(never)] fn cmp_pair(p: &Two, q: &Two) -> bool {
    p == q // CMPPAIR
}
#[inline(never)] fn cmp_bytes(p: &[u8; 4], q: &[u8; 4]) -> bool {
    p == q // CMPBYTES
}

fn compared(mode: &str) {
    let (a, b): (u32, u32) = (number_in("17"), number_in("300"));
    pause();
    let n: i32 = match mode {
        "cmp_equal" => cmp_equal(a, b).into(),
        "cmp_less" => cmp_less(a, b).into(),
        "cmp_adult" => cmp_adult(a).into(),
        "cmp_allowed" => cmp_allowed(a, black_box(true)).into(),
        "cmp_within" => cmp_within(a).into(),
        "cmp_grade" => cmp_grade(a) as i32,
        "cmp_bigger" => cmp_bigger(a, b) as i32,
        "cmp_cap" => cmp_cap(b) as i32,
        "cmp_pair" => cmp_pair(black_box(&Two { a: 40, b: 300 }), black_box(&Two { a: 40, b: 301 })).into(),
        "cmp_bytes" => cmp_bytes(black_box(&[1, 2, 3, 4]), black_box(&[1, 2, 3, 5])).into(),
        _ => panic!("no such mode: {}", mode),
    };
    let n = black_box(n); pause(); assert_eq!(n, 9999, "the part");
}

// Members of one word that a getter takes out of it (4c), and a struct of three bytes that comes in one register.
#[cfg(debug_assertions)]
struct Dye(u32);
#[cfg(debug_assertions)]
impl Dye {
    #[inline(never)] fn new(r: u8, g: u8, b: u8) -> Dye { Dye((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)) }
    #[inline(never)] fn blue(&self) -> u32 {
        self.0 & 0x7f // DYEBLUE
    }
    #[inline(never)] fn red(&self) -> u32 {
        self.0 >> 16 & 0xff // DYERED
    }
}
/// A pixel of a file's bytes, whose `red` is a `u32` with no cast and whose `green` is cut by one.
#[cfg(debug_assertions)]
struct Pixel(u32);
#[cfg(debug_assertions)]
impl Pixel {
    fn new(px: &[u8]) -> Pixel {
        Pixel(u32::from(px[0]) << 16 | u32::from(px[1]) << 8 | u32::from(px[2])) // PIXELPUT
    }
    fn red(&self) -> u32 {
        self.0 >> 16 & 0xff // PIXELRED
    }
    fn green(&self) -> u8 {
        (self.0 >> 8) as u8 // PIXELGREEN
    }
}
/// The mask leaves nothing out of a small number.
#[cfg(debug_assertions)]
fn ring_slot(head: u32) -> u32 { head & 63 }
// The same of three `u32`, where no type says where a member ends.
#[cfg(debug_assertions)]
struct Hue(u32);
#[cfg(debug_assertions)]
impl Hue {
    #[inline(never)] fn new(r: u32, g: u32, b: u32) -> Hue {
        Hue(r << 16 | g << 8 | b)
    }
    #[inline(never)] fn of_bytes(red: u8, green: u8, blue: u8) -> Hue {
        Hue(u32::from(red) << 16 | u32::from(green) << 8 | u32::from(blue))
    }
    #[inline(never)] fn low(&self) -> u32 {
        self.0 & 0xff // HUELOW
    }
    #[inline(never)] fn blue(&self) -> u32 {
        self.0 & 0x7f // HUEBLUE
    }
    #[inline(never)] fn red(&self) -> u32 {
        self.0 >> 16 & 0xff // HUERED
    }
}
#[cfg(debug_assertions)]
#[inline(never)] fn hue_green(c: u32) -> u32 {
    c >> 8 & 0xff // HUEGREEN
}
#[cfg(debug_assertions)]
#[inline(never)] fn on_one_line(v: &[u32; 2]) -> u32 {
    (v[0] ^ v[1]) >> 8 & 0xff // ONONELINE
}
#[cfg(debug_assertions)]
#[derive(Clone, Copy)] struct Version { major: u8, minor: u8, patch: u8 }
#[cfg(debug_assertions)]
#[inline(never)] fn patch_of(v: Version) -> u32 { // PATCHFN
    u32::from(v.patch) + u32::from(v.minor > v.major)
}

// A constant below 0 put into an `i16` field and calculated with right after (A8).
#[cfg(debug_assertions)]
struct Shift { from: i16, by: i16 }
#[cfg(debug_assertions)]
#[inline(never)] fn shifted(by: i16) -> i16 {
    let s = Shift { from: -300, by }; // SHIFTFROM
    s.from + s.by // SHIFTSUM
}

// An `i16` below 0 that is loaded without its sign and gets it by an instruction of its own (A7).
#[cfg(debug_assertions)]
#[inline(never)] fn quartered(n: &i16) -> i16 { *n >> 2 } // QUARTERED

// Numbers of the code's that something else decided, and one that nothing else did.
#[inline(never)] fn of_arguments(n: u8) -> u8 { n + 4 } // OFARGS
#[inline(never)] fn topped(a: u8, b: u8) -> u8 { a.saturating_add(b) } // TOPPED
#[inline(never)] fn topped16(a: u16, b: u16) -> u16 { a.saturating_add(b) } // TOPPED16
#[inline(never)] fn topped32(a: u32, b: u32) -> u32 { a.saturating_add(b) } // TOPPED32
#[inline(never)] fn fullest(n: u8) -> u8 { if n > 4 { 255 } else { n } } // FULLEST
#[inline(never)] fn seats(text: &str, guests: &u32) -> u32 {
    let base: u32 = text.parse().unwrap();
    base * 3 + u32::from(*guests > 4) // SEATS
}
#[inline(never)] fn fee(text: &str, late: &u32) -> u32 {
    let base: u32 = text.parse().unwrap();
    if *late > 4 { base + 5 } else { base } // FEE
}
#[inline(never)] fn text_only(text: &str) -> u32 {
    let base: u32 = text.parse().unwrap();
    base * 3 + 5 // TEXTONLY
}
// The 0 of `kind` is in the upper half of a `mov w8, #4`: so a newer rustc writes `OneWord { id: 4, kind: 0, flags: 0, level: 0 }`, where this one stores each member.
#[repr(C)] struct OneWord { id: u32, kind: u16, flags: u8, level: u8 }
#[inline(never)] fn in_one_word() -> OneWord { unsafe { std::mem::transmute(4u64) } } // INONEWORD
fn second_argument() -> u32 { black_box(std::env::args().nth(2).unwrap()).parse().unwrap() }
extern "C" { fn c_meter0(text: *const std::ffi::c_char) -> i64; fn c_meter2(text: *const std::ffi::c_char) -> i64; }

// Numbers of the code's in a build that is not optimised: one that an instruction makes has the line of its statement, one that is loaded from the code's data has none.
#[cfg(debug_assertions)]
#[inline(never)] fn grade(points: u32) -> char {
    match points {
        91..=100 => 'A',
        80..=90 => 'B', // LITGRADE
        70..=79 => 'C',
        _ => 'F',
    }
}
#[cfg(debug_assertions)]
#[inline(never)] fn transposed(m: &[[i32; 3]; 3]) -> [[i32; 3]; 3] {
    let mut out = [[0; 3]; 3]; // LITZEROS
    for i in 0..3 {
        for j in 0..i {
            out[i][j] = m[j][i];
            out[j][i] = m[i][j];
        }
    }
    out
}
#[cfg(debug_assertions)]
#[inline(never)] fn highest(prices: &[u32]) -> u32 {
    let mut best = 0;
    for &p in &prices[1..] {
        if p > best { best = p; }
    }
    best
}
// The function that panics never comes to its `ret`.
#[cfg(debug_assertions)]
#[inline(never)] fn dearest() {
    let prices = [990, 450, 720, 130]; // LITPRICES
    let top = highest(&prices);
    assert_eq!(top, 990, "the highest price");
}
// The address of the table is made on the line of the statement before the one that reads it.
#[cfg(debug_assertions)]
const NIGHTLY: [u32; 3] = [60, 85, 140];
#[cfg(debug_assertions)]
struct Booking { room: usize, nights: u32 }
#[cfg(debug_assertions)]
#[inline(never)] fn stay(bookings: &[Booking]) -> u32 {
    let booking = &bookings[0];
    let billed = booking.nights + 1; // LITBILLED
    NIGHTLY[booking.room] * billed // LITSTAY
}
#[cfg(debug_assertions)]
#[inline(never)] fn stay_read(room: &str, nights: &str) -> u32 {
    let (room, nights): (usize, u32) = (number_in(room), number_in(nights));
    let billed = nights + 1; // LITBILLEDREAD
    NIGHTLY[room] * billed // LITSTAYREAD
}

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    if mode.starts_with("cmp_") { return compared(&mode) }
    if let Some((of, word, by)) = came(&mode) {
        let (mut word, by) = (black_box(word), black_box(by));
        // The word of c_usedseg is a constant that is stored with no system call before the product.
        if !mode.starts_with("c_usedseg") { pause(); }
        let n = black_box(unsafe { of((&raw mut word).cast_const().cast(), &by) }); pause(); assert_eq!(n, 7, "the member"); return
    }
    let mut s = black_box(Sum { all: 0, other: 7 });
    let (a, b) = match mode.as_str() { "short" | "parts" => (70001, 3), "masked" | "keep8" | "loaded" | "loadover" | "loadall" => (700, 3), "pack" | "packhi" | "over" | "written" | "cast" => (4295041861, 3), "signed" => (8589934585, 1), _ => (1037, 4) };
    let (a, b) = (black_box(a), black_box(b));
    fill(&mut s, a, b);
    pause();
    let row = match mode.as_str() {
        "short" => short(&s),
        "masked" => masked(&s),
        "flipped" => flipped(&s),
        "cleared" => cleared(&s),
        "minus" => minus(&s),
        "pack" => { let p = black_box(pack(made(&a, &b), black_box(6))); pause(); assert_eq!(p.lo, 5, "the first"); return }
        "packhi" => { let p = black_box(packhi(black_box(6), made(&a, &b))); pause(); assert_eq!(p.hi, 5, "the second"); return }
        "parts" => { let p = black_box(parts(made(&a, &b), black_box(6), 9)); pause(); assert_eq!(p.a, 5, "the first"); return }
        "sethi" => { let p = black_box(sethi(both(&black_box(5), &black_box(6)))); pause(); assert_eq!(p.lo, 4, "the first"); return }
        "over" => { let p = black_box(over(made(&a, &b))); pause(); assert_eq!(p as u16, 6, "the lowest"); return } // OVERLOW
        "keep8" => { let mut r = black_box(Bytes { before: 1, n: 0, after: 2, last: 3 }); keep8(&mut r, made(&a, &b)); pause(); assert_eq!(black_box(r).n, 5, "the byte"); return }
        "sum8" => { let mut r = black_box(Bytes { before: 1, n: 0, after: 2, last: 3 }); let of = black_box([200u8, 100]); pause(); sum8(&mut r, &of[0], &of[1]); pause(); assert_eq!(black_box(r).n, 5, "the byte"); return }
        "divu" => { let of = black_box([3000000000u32, 7]); pause(); let n = black_box(divu(&of[0], &of[1])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "divi" => { let of = black_box([-1294967296i32, -7]); pause(); let n = black_box(divi(&of[0], &of[1])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "sum" => { let of = black_box([-1294967296i32, 2000000000]); pause(); let n = black_box(sum(&of[0], &of[1])); pause(); assert_eq!(n, 5, "the sum"); return }
        "turned" => { let of = black_box([0u8, 0, 1, 44]); pause(); let n = black_box(turned(&of)); pause(); assert_eq!(n, 5, "the number"); return }
        "next" => { let of = black_box([0u8, 0, 1, 44]); pause(); let n = black_box(next(&of)); pause(); assert_eq!(n, 5, "the next"); return }
        "loadover" => { let n = black_box([1, made(&a, &b)]); pause(); let n = black_box(loaded_over(black_box(&n))); pause(); assert_eq!(n, 5, "the byte"); return }
        "loadall" => { let n = black_box([1, made(&a, &b)]); pause(); let n = black_box(loaded_all(black_box(&n))); pause(); assert_eq!(n, 5, "the byte"); return }
        "loaded" => { let n = black_box(made(&a, &b)); pause(); let n = black_box(loaded(black_box(&n))); pause(); assert_eq!(n, 5, "the byte"); return } // READ
        "written" => { let text = pack(made(&a, &b), black_box(6)).lo.to_string(); pause(); assert_eq!(text, "x", "the first"); return }
        "byte" => { let of = black_box([700u32, 3]); let mut r = black_box(Bytes { before: 1, n: 0, after: 2, last: 3 }); pause(); byte(&mut r, times(of[0], of[1])); pause(); assert_eq!(black_box(r).n, 5, "the byte"); return }
        "fourtimes" => { let n = black_box(42u8); let mut r = black_box([1u32, 2]); pause(); four_times(&mut r, n); pause(); let n = black_box(black_box(r)[0] as u8); assert_eq!(n, 5, "one of four"); return }
        "tenthof" => { let n = black_box(700u32); let mut r = black_box([1u32, 2]); pause(); tenth_of(&mut r, &n); pause(); assert_eq!(black_box(r)[0], 5, "a tenth"); return }
        "apart" => {
            let v = black_box([[0u32; 3]; 8]); let of = black_box([&v[1] as *const [u32; 3], &v[6]]); let mut r = black_box([1isize, 2]); pause();
            apart(&mut r, &of); pause(); assert_eq!(black_box(r)[0], 7, "how far apart"); return
        }
        "signed" => signed(&s),
        "bumped" => { let key = black_box(black_box(3u64) << 32 | black_box(4)); pause(); let n = black_box(first(bump(key))); pause(); assert_eq!(n, 99, "the first"); return } // BUMPED
        "givenhigh" => { let of = black_box([11_355u32, 3]); let n = black_box(times(of[0], of[1])); pause(); let n = black_box(given_high(black_box(n))); pause(); assert_eq!(n, 5, "the second byte"); return }
        "shard" | "shardput" | "shardlet" => {
            let of = black_box([70_700u64 * 1024 * 1024 + 7, 4096]); let id = black_box(of[0].wrapping_mul(of[1])); let (mut to, mut then) = (black_box((1u8, 2u8)), black_box((1u8, 2u32))); pause();
            let n = if mode == "shard" { u32::from(black_box(shard(black_box(id)))) } else if mode == "shardlet" { shard_let(black_box(&mut then), black_box(id)); black_box(then).0.into() } else { shard_put(black_box(&mut to), black_box(id)); black_box(to).0.into() }; pause(); assert_eq!(n, 5, "of the upper half"); return
        }
        "givenport" => { let n: u16 = black_box(number_in("34065")); let n = black_box(port_high(black_box(n))); pause(); assert_eq!(n, 5, "the byte of a port"); return }
        "upper" => { let of = black_box([700u32, 3]); let n = black_box(times(of[0], of[1])); pause(); let n = black_box(upper(black_box(&n))); pause(); assert_eq!(n, 5, "without the byte"); return }
        "top" => { let of = black_box([70001u32, 700]); let n = black_box(times(of[0], of[1])); pause(); let n = black_box(top(black_box(&n))); pause(); assert_eq!(n, 5, "the upper half"); return }
        "second" => { let n = black_box(second(both(&black_box(5), &black_box(6)))); pause(); assert_eq!(n, 9, "the second"); return }
        "endstart" => { let l = black_box(Lap { start: number_in("1769000000000"), end: number_in("1769000000123") }); pause(); let n = black_box(lap(&l)); pause(); assert_eq!(n, 5, "the time"); return }
        "endbelow" => { let l = black_box(LapBelow { end: number_in("-8999999877"), start: number_in("-9000000000") }); pause(); let n = black_box(lap_below(&l)); pause(); assert_eq!(n, 5, "the time"); return }
        "hashtag" | "hashsum" | "hashslot" | "hashbits" => {
            let h = black_box(Hashed { hash: number_in("1311768467463790320"), seed: number_in("97"), size: number_in("5000000300") }); pause();
            let n = match mode.as_str() { "hashtag" => u32::from(black_box(hash_tag(&h))), "hashsum" => u32::from(black_box(hash_sum(&h))), "hashslot" => black_box(hash_slot(&h)), _ => u32::from(black_box(hash_bits(&h))) };
            pause(); assert_eq!(n, 5, "some bits of the hash"); return
        }
        "hashless" => { let h = black_box(Hashed { hash: number_in("14695981039346656037"), seed: number_in("97"), size: 0 }); pause(); let n = black_box(hash_less(&h)); pause(); assert_eq!(n, 5, "the hash"); return }
        "arrayless" => { let (i, j) = (black_box(0), black_box(1)); let n = black_box(array_less(i, j)); pause(); assert_eq!(n, 5, "the time"); return }
        "low8l" => { let v = black_box([number_in::<u64>("1769000000123"), number_in("1769000000000")]); pause(); let n = black_box(low_8l(&v)); pause(); assert_eq!(n, 5, "the time"); return }
        "one32" => { let (a, b) = (black_box(number_in::<u32>("300")), black_box(number_in::<u32>("5"))); pause(); let n = black_box(one_32(&a, &b)); pause(); assert_eq!(n, 9, "the rest"); return }
        "inpair" | "bothofpair" | "inconst" => {
            let p = if mode == "inconst" { Box::new(Pair { lo: 300, hi: 7 }) } else { Box::new(Pair { lo: number_in("300"), hi: number_in("7") }) }; let p = black_box(p); let p = black_box(Box::new(*p)); let b = black_box(number_in::<u32>("5")); pause();
            let n = if mode == "bothofpair" { black_box(both_of_pair(&p)) } else { black_box(in_pair(&b, &p)) }; pause(); assert_eq!(n, 9, "the rest"); return
        }
        "bytes8" => { let b = black_box(["11", "22", "33", "44", "55", "66", "77", "88"].map(number_in::<u8>)); let b = black_box(b); pause(); let n = black_box(bytes_8(&b)); pause(); assert_eq!(n, 9, "a byte"); return }
        "evened" => { let n = black_box(less(&black_box(9), &black_box(2))); pause(); let n = black_box(evened(*black_box(&n))); pause(); assert_eq!(n, 5, "the even one"); return }
        "evenlow" => { let p = black_box(both(&black_box(6), &black_box(6))); pause(); let n = black_box(evenlow(*black_box(&p))); pause(); assert_eq!(n, 5, "the even one"); return }
        "amid" => { let mut p = black_box(Parts { a: 9, b: 9, c: 9 }); code(&mut p, &black_box(200)); rest(&mut p); pause(); let all = black_box([Parts { a: 1, b: 1, c: 1 }, p, Parts { a: 3, b: 3, c: 3 }, Parts { a: 4, b: 4, c: 4 }]); let all = black_box(all); let text = status(&all[1]).to_string(); pause(); assert_eq!(text, "x", "the first"); return }
        "odd" => { let n = black_box(times(black_box(700), black_box(3))); pause(); let n = black_box(odd(black_box(&n))); let n = black_box(upper(black_box(&n))); pause(); assert_eq!(n, 5, "without the byte"); return }
        "cast" => cast(&s),
        "wide" => { let key = black_box(black_box(0u64) << 32 | black_box(298)); pause(); let text = wide(bump(key)).to_string(); pause(); assert_eq!(text, "x", "the first"); return }
        "argb" => { let p = black_box(argb(times(black_box(700), black_box(3)), black_box(0))); pause(); let text = rgb(black_box(&p)).to_string(); pause(); assert_eq!(text, "x", "the colour"); return }
        "length" => { let h = black_box([7u8, 0, 1, 44]); pause(); let text = length(black_box(&h)).to_string(); pause(); assert_eq!(text, "x", "the length"); return }
        "total" => { let n = black_box(total(&[30, 41, 85])); pause(); assert_eq!(n, 5, "the total"); return }
        "cost" => { let n = black_box(cost(&[(2, 450), (3, 1000)])); pause(); assert_eq!(n, 5, "the cost"); return }
        "hidden" => { let n = black_box(total(black_box(&[30, 41, 85]))); pause(); assert_eq!(n, 5, "the total"); return }
        "mean" => { let n = black_box(mean(black_box(&[3, 4, 8]))); pause(); assert_eq!(n, 6, "the mean"); return }
        "tries" => { let mut n = black_box(0); for _ in 0..black_box(4) { n = again(n); } let n = black_box(n); pause(); assert_eq!(n, 5, "the tries"); return }
        "parsed" => { let n = black_box(parsed(black_box("timeout=30").split('=').nth(1).unwrap())); pause(); assert_eq!(n, 5, "the timeout"); return }
        "price" => { let kind = black_box(2); pause(); let n = black_box(price(&kind, 3)); pause(); assert_eq!(n, 5, "the price"); return }
        "packed" => { let kind = black_box(1); pause(); let n = black_box(packed(&kind)); pause(); assert_eq!(n, 5, "the pack"); return }
        "above" => { let n = black_box(10); pause(); let n = black_box(above(&n, black_box(&[90, 1]))); pause(); assert_eq!(n, 5, "the sum"); return }
        "joined" => { let v = black_box([10u32, 20]); pause(); let n = black_box(joined(&v)); pause(); assert_eq!(n, 5, "the whole"); return }
        "across" => { let v = black_box([10u32, 20]); pause(); let n = black_box(across(&v)); pause(); assert_eq!(n, 5, "the middle"); return }
        "green" => { let v = black_box([200u32, 100, 50]); pause(); let n = black_box(green(&v)); pause(); assert_eq!(n, 100, "the green"); return }
        #[cfg(debug_assertions)]
        "dashes" => { assert_eq!(amount(black_box("--")), None); let n = amount(black_box("301")).unwrap(); pause(); assert_eq!(n, 5, "the amount"); return }
        "blue" => { let n = black_box(Rgb::new(10, 20, 200).blue()); pause(); assert_eq!(n, 200, "the blue"); return }
        "positive" => { let v = black_box([9u32, 9]); pause(); let n = black_box(positive(&v)); pause(); assert_eq!(n, 5, "the second byte"); return }
        "network" => { let (v, i) = black_box((70u32, 3usize)); pause(); let n = black_box(wire(&black_box(v), i)); pause(); assert_eq!(n, 5, "the last byte"); return }
        "highest" => { let (v, i) = black_box((112000u32, 0usize)); pause(); let n = black_box(wire(&black_box(v), i)); pause(); assert_eq!(n, 5, "the first byte"); return }
        "shrunk" => { let v = black_box(70u32); pause(); let n = black_box(shrunk(&v)); pause(); assert_eq!(n, 5, "the byte"); return }
        "share" => { let n = black_box(share(black_box(&[30, 41, 85, 12]))); pause(); assert_eq!(n, 5, "the share"); return }
        "aligned" => { let n = black_box(aligned(13)); pause(); assert_eq!(n, 5, "the size"); return }
        "midpoint" => { let n = black_box(midpoint(11, 25)); pause(); assert_eq!(n, 5, "the middle"); return }
        "rotated" => { let n = black_box(rotated(5, 3)); pause(); assert_eq!(n, 80, "the turned one"); return }
        "dotted" => { let n = black_box(dotted(black_box("10.0.1.7"))); pause(); assert_eq!(n, 5, "the address"); return }
        "repeated" => { let n = black_box(210u32); pause(); let n = black_box(repeated(&n)); pause(); assert_eq!(n, 5, "the byte"); return }
        "folded" => { let v = black_box(4u32); pause(); let n = black_box(folded(&v)); pause(); assert_eq!(n, 5, "the fold"); return }
        "thrice" => { let v = black_box(9u32); pause(); let n = black_box(thrice(&v)); pause(); assert_eq!(n, 5, "the turns"); return }
        "pages" => { let n = black_box(pages(black_box(300))); pause(); assert_eq!(n, 5, "the pages"); return }
        "carry" => { let n = black_box(carry(black_box(200), black_box(100))); pause(); assert_eq!(n, 5, "the carry"); return }
        "rest" => { let n = black_box(leftover(total(black_box(&[100, 200, 300])), 512)); pause(); assert_eq!(n, 5, "what is left"); return }
        "clear" => { let n = black_box(clear(total(black_box(&[4000, 100, 48])), !4096)); pause(); assert_eq!(n, 5, "the rest"); return }
        "twice" => { let n = black_box(twofold(black_box(13))); pause(); assert_eq!(n, 5, "the two"); return }
        "slot" => { let k = black_box(1usize); pause(); let n = black_box(slot(&k)); pause(); assert_eq!(n, 5, "the slot"); return }
        "masked8" => { let k = black_box(1usize); pause(); let n = black_box(masked8(&k)); pause(); assert_eq!(n, 5, "the entry"); return }
        "split" => { let n = black_box(split(total(black_box(&[30, 41, 85, 12])), black_box(4))); pause(); assert_eq!(n, 5, "the share"); return }
        "splitx" => { check(split(total(black_box(&[30, 41, 85, 12])), black_box(4)), 168); return }
        "quarter" => { check(quarter(total(black_box(&[30, 41, 85, 12]))), 168); return }
        "quarterm" => { let all = black_box(168u64); pause(); check(quarter(*black_box(&all)), 168); return }
        "turnedround" | "xorconst" | "mid16" | "addconst" | "xorwait" | "addwait" | "addkept" | "addback" | "c_addback2" | "addtext" | "addchain" | "addloop" => {
            let (x, v) = (black_box(1004u32), black_box([304u16, 700])); let mut r = black_box(Kinds { all: 5, tag: 7, kind: 0 }); pause();
            match mode.as_str() { "turnedround" => turned_round(&mut r, x), "xorconst" => xor_const(&mut r, x), "addconst" => add_const(&mut r, x), "xorwait" => xor_wait(&mut r, x), "addwait" => add_wait(&mut r, x),
                "addkept" => add_kept(&mut r, x), "addback" => r.kind = add_back(x) as u8, "addchain" => add_chain(&mut r, x, black_box(&304)), "addloop" => { let all: Vec<u8> = (0..6000u32).map(|i| (i * 7 + 3) as u8).collect(); add_loop(&mut r, black_box(&all)) }
                "addtext" => text_cut(&mut r, black_box("1004")), "c_addback2" => r.kind = unsafe { c_addback2(x) } as u8, _ => mid_16(&mut r, v[0], v[1]) }
            let r = black_box(&r); let n = black_box(u32::from(r.kind)); pause(); assert_eq!(n, 99, "{} {}", r.tag, r.all); return
        }
        "widewait" => { let v = black_box([100u8, 20, 202]); pause(); let n = wide_wait(v[0], v[1], v[2]); println!("waits"); let n = black_box(wait_low(n)); pause(); assert_eq!(n, 99, "a byte"); return }
        "negwait" => {
            let v = black_box([-300i16, -204]); pause();
            let n = black_box({ let r = wait_16(v[0], v[1]) as u8; if v[0] < 0 { pause() } r as u32 }); // NEGWAIT
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "oneline" => {
            let v = black_box([17i32, 22]); let mut all = Vec::new(); pause(); one_line(&mut all, v[0], v[1]);
            let n = black_box(i32::from(all[0])); pause(); assert_eq!(n, -5, "a difference"); return
        }
        "sgnsum" | "sgnsumn" | "sgnmul" | "sgndiv" | "sgnrem" | "sgnshr" | "sgnsensor" => {
            let (mut i, mut u) = (Vec::new(), Vec::new()); let v = black_box([-56i32, 200, -100, 7, 1, 18, 21, 4]); pause();
            let right = match mode.as_str() {
                "sgnsum" => { sgn_sum(&mut i, v[0], v[1]); 144 } "sgnsumn" => { sgn_sum(&mut i, v[2], v[2]); -200 } "sgnmul" => { sgn_mul(&mut i, v[2], v[7]); -400 } "sgndiv" => { sgn_div(&mut u, v[2], v[3]); -14 }
                "sgnrem" => { sgn_rem(&mut u, v[2], v[3]); -2 } "sgnshr" => { sgn_shr(&mut u, v[2], v[4]); -50 } _ => { sgn_sensor(&mut u, v[5], v[6]); -3 }
            };
            let n = if u.is_empty() { i32::from(black_box(&i)[0]) } else { i32::from(black_box(&u)[0]) };
            sgn_is(n, right); return
        }
        "sgneight" => {
            let mut s = black_box(SgnEight { seed: 5404, hash: 0, a: 0, by: 0 }); pause(); sgn_seeded(&mut s); pause(); sgn_taken(&mut s); pause(); sgn_eight(&mut s); pause();
            let n = black_box(&s).by; pause(); assert_eq!(n, 99, "the byte"); return
        }
        "sgnmid" | "sgnlit" => {
            let mut s = black_box(SgnMid { from: -300, to: 5, half: 0 }); pause(); if mode == "sgnmid" { sgn_mid(&mut s) } else { sgn_lit(&mut s) }
            pause(); let n = black_box(&s).half; pause(); assert_eq!(n, 99, "the half"); return
        }
        "sgnspan" => { let mut s = black_box(SgnSpan { from: -300, to: 5, half: 0 }); pause(); sgn_span(&mut s); pause(); let n = black_box(&s).half; pause(); assert_eq!(n, 99, "the half"); return }
        "sgnlap" => { let mut s = black_box(SgnLap { then: 4_000_000_000, now: 4_000_000_123, laps: 0 }); pause(); sgn_lap(&mut s); pause(); let n = black_box(&s).laps; pause(); assert_eq!(n, 99, "the laps"); return }
        "sgnstep" => { let mut s = black_box(SgnStep { base: 14, step: -2, at: 0 }); pause(); sgn_step(&mut s); pause(); let n = black_box(&s).at; pause(); assert_eq!(n, 99, "the index"); return }
        "sgnowed" => { let mut s = black_box(SgnOwed { balance: -300, paid: 1000, left: 0 }); pause(); sgn_owed(&mut s); pause(); let n = black_box(&s).left; pause(); assert_eq!(n, 99, "the rest"); return }
        "sgnhash" => { let mut s = black_box(SgnHash { hash: 0xcbf2_9ce4_8422_2325, by: 0 }); pause(); sgn_hash(&mut s); pause(); let n = black_box(&s).by; pause(); assert_eq!(n, 99, "the number"); return }
        "sgncount" => {
            let t = black_box(["100", "4000000000"]); let mut c = black_box(SgnCounter { previous: 0, current: 0, delta: 0 });
            pause(); c.previous = t[0].parse().unwrap(); c.current = t[1].parse().unwrap(); sgn_count(&mut c); pause(); sgn_is(black_box(&c).delta, 5); return
        }
        "sgnless" => { let t = black_box(["-5", "100"]); let mut o = black_box(0); pause(); sgn_less(&mut o, t[0].parse().unwrap(), t[1].parse().unwrap()); pause(); sgn_is(*black_box(&o), 5); return }
        "less32" => { let mut c = black_box(SgnCounter { previous: 1_000_000_000, current: 4_000_000_123, delta: 0 }); pause(); sgn_count(&mut c); pause(); sgn_is(black_box(&c).delta, 99); return }
        "sgnfew" => {
            let mut s = black_box(SgnFew { seed: 1000, raw: 0, a: 0, by: 0 }); pause(); sgn_raw(&mut s); pause(); sgn_widen(&mut s); pause(); sgn_few(&mut s); pause();
            let n = black_box(&s).by; pause(); assert_eq!(n, 99, "the few"); return
        }
        "gap32" | "chain32" => {
            let mut c = black_box(SgnCounter { previous: if mode == "gap32" { 4_000_000_000 } else { 4_000_000_100 }, current: 4_000_000_123, delta: 0 }); pause();
            if mode == "gap32" { sgn_count(&mut c) } else { sgn_first(&mut c); pause(); sgn_next(&mut c) }
            pause(); sgn_is(black_box(&c).delta, 99); return
        }
        "sgnslot" => { let n = black_box([4_000_000_123u32]); pause(); let n = black_box(sgn_slot(&n[0])); pause(); assert_eq!(n, 99, "the slot"); return }
        "sgnpcm" => { let n = black_box([40_000u16]); pause(); let n = black_box(sgn_pcm(&n[0])); pause(); assert_eq!(n, 99, "the sample"); return }
        "sgnboth" => { let v = black_box([-600i16, 700]); pause(); let n = black_box(sgn_both(&v)); pause(); assert_eq!(n, 99, "the share"); return }
        "sgnhalves" => { let v = black_box([-300i16, -500]); pause(); let n = black_box(sgn_halves(&v)); pause(); assert_eq!(n, 99, "the halves"); return }
        "c_twelve0" | "c_twelve2" => {
            let n = black_box([32_468u32]); pause();
            let n = black_box(unsafe { if mode == "c_twelve0" { c_twelve0(&n[0]) } else { c_twelve2(&n[0]) } }); pause(); assert_eq!(n, 99, "one more"); return
        }
        "sgnpage" | "sgnkind" => {
            let n = black_box([-300i32]); pause();
            let n = black_box(if mode == "sgnpage" { sgn_page(&n[0]) } else { sgn_kind(&n[0]) }); pause(); assert_eq!(n, 99, "one more"); return
        }
        "lead32" => { let mut l = black_box(SgnLead { a: -5, b: -300, by: 0 }); pause(); sgn_lead(&mut l); pause(); let n = black_box(&l).by; pause(); assert_eq!(n, 99, "the lead"); return }
        "gap16" => {
            let mut s = black_box(SgnShort { now: 40_100, before: 40_000, by: 0 }); pause(); sgn_short(&mut s); pause();
            let n = black_box(&s).by; pause(); assert_eq!(n, 99, "the gap"); return
        }
        "drift" => {
            let v = black_box([993i32, 1000]); let mut all = Vec::new(); pause(); drift_by(&mut all, v[0], v[1]);
            let n = black_box(i32::from(all[0])); pause(); assert_eq!(n, -7, "behind"); return
        }
        "givenbyte" => { let v = black_box([300u32, 20]); pause(); let k = sum_19(v[0], v[1]); println!("given"); put_given(k); return }
        "givenwhole" => { let v = black_box([300u32, 20]); pause(); let k = sum_21(v[0], v[1]); println!("given"); put_whole(k); return }
        "printwiden" => {
            let v = black_box([200u32, 100]); pause(); let r = cut_then_print(&v); println!("the byte is there");
            let n = black_box(u32::from(r)); // PRINTWIDEN
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "printcut" => {
            let v = black_box([200u32, 100]); pause(); let r = whole_then_print(&v); println!("the number is there");
            let n = black_box(r & 0xff); // PRINTCUT
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "callswiden" => {
            let (v, mut s) = (black_box([200u32, 100]), 0); pause(); let r = cut_then_call(&v); for i in 0..12 { s += call_on(black_box(&i)); }
            let n = black_box(u32::from(r)); // CALLSWIDEN
            pause(); assert_eq!(n, 99, "a byte beside {s}"); return
        }
        "callscut" => {
            let (v, mut s) = (black_box([200u32, 100]), 0); pause(); let r = whole_then_call(&v); for i in 0..12 { s += call_on(black_box(&i)); }
            let n = black_box(r & 0xff); // CALLSCUT
            pause(); assert_eq!(n, 99, "a byte beside {s}"); return
        }
        "c_waitcut0" | "c_waitcut2" => {
            let (v, mut byte) = (black_box([200u32, 100]), black_box(1u8)); pause(); unsafe { if mode == "c_waitcut0" { c_waitcut0(&mut byte, v.as_ptr()) } else { c_waitcut2(&mut byte, v.as_ptr()) } } pause();
            let n = black_box(&byte); assert_eq!(u32::from(*n), 99, "a byte in C"); return
        }
        "c_blocks0" | "c_blocks2" => {
            let v = black_box([300_000_000u64, 5]); pause(); let n = black_box(unsafe { if mode == "c_blocks0" { c_blocks0(v.as_ptr()) } else { c_blocks2(v.as_ptr()) } }); pause();
            assert_eq!(n, 99, "the blocks"); return
        }
        "c_blocknext0" | "c_blocknext2" => {
            let v = black_box([700_000_000u64, 5]); pause(); let n = black_box(unsafe { if mode == "c_blocknext0" { c_blocknext0(v.as_ptr()) } else { c_blocknext2(v.as_ptr()) } }); pause();
            assert_eq!(n, 99, "the blocks"); return
        }
        "c_bare0" | "c_bare2" => { let x = black_box(1000u32); pause(); check(unsafe { if mode == "c_bare0" { c_bare0(x) } else { c_bare2(x) } }.into(), 99); return } // BAREFROM
        "rightcut" => { let v = black_box([270_003u64, 100_000]); pause(); check(right_cut(&v).into(), 70_003); return } // RIGHTCALL
        "lastone" => { let all = black_box(1192u64); pause(); check(lastone(*black_box(&all)).into(), 1192); return } // LASTCALL
        "rot" => { let t = black_box([rot(black_box(b'L'), black_box(3)), rot(black_box(b'M'), black_box(3))]); pause(); assert_eq!(String::from_utf8(t.to_vec()).unwrap(), "NO", "the letters"); return }
        "mix" => { let t = black_box(mix(black_box(b"Hi"), black_box(b"aB"))); pause(); assert_eq!(String::from_utf8(t.to_vec()).unwrap(), "NO", "the letters"); return }
        "disc" => { let n = black_box(disc(black_box(250))); pause(); assert_eq!(n, 5, "the price"); return }
        "later" => { let n = black_box(later(205)); pause(); assert_eq!(n, 5, "the byte"); return }
        "eighth8" => { let n = black_box(eighth8(205)); pause(); assert_eq!(n, 5, "the byte"); return }
        "rounded" => { let v = black_box(16u32); pause(); let n = black_box(rounded(&v)); pause(); assert_eq!(n, 5, "the round"); return }
        "twicelow" => { let n = black_box(twice_low(number_in("300"))); pause(); assert_eq!(n, 6, "twice the byte"); return }
        "doublecut" => { let n = black_box(double_cut(number_in("300"))); pause(); assert_eq!(n, 6, "the double"); return }
        "notcut" => { let n = black_box(not_cut(number_in("300"))); pause(); assert_eq!(n, 6, "the other bits"); return }
        "wrapcut" => { let n = black_box(wrap_cut(number_in("300"))); pause(); assert_eq!(n, 6, "the wrapped double"); return }
        "shiftwhole" => { let n = black_box(shift_whole(number_in("300"))); pause(); assert_eq!(n, 6, "the whole double"); return }
        "longlet" => { let n = black_box(long_let(number_in("300"))); pause(); assert_eq!(n, 6, "the long double"); return }
        "timesb" => { let n = black_box(times_b(number_in("300"))); pause(); assert_eq!(n, 6, "the product"); return }
        "plusb" => { let n = black_box(plus_b(number_in("300"))); pause(); assert_eq!(n, 6, "the next one"); return }
        "minusb" => { let n = black_box(minus_b(number_in("300"))); pause(); assert_eq!(n, 6, "the one before"); return }
        "halfb" => { let n = black_box(half_b(number_in("300"))); pause(); assert_eq!(n, 6, "the half"); return }
        "oneb" => { let n = black_box(one_b(number_in("300"))); pause(); assert_eq!(n, 6, "the next one"); return }
        "sixteenb" => { let n = black_box(sixteen_b(number_in("70000"))); pause(); assert_eq!(n, 6, "the next one"); return }
        "fieldb" => { let n = black_box(field_b(number_in("300"))); pause(); assert_eq!(n, 6, "the double"); return }
        "callb" => { let n = black_box(call_b(number_in("300"))); pause(); assert_eq!(n, 6, "the double"); return }
        "c_plusb" => { let n = black_box(unsafe { c_plusb0(black_box(number_in("300"))) }); pause(); assert_eq!(n, 6, "the next one"); return }
        "flipcut" => { let n = black_box(flip_cut(number_in("300"))); pause(); assert_eq!(n, 6, "the other bits of the byte"); return }
        "low600" => { let n = black_box(low_600(number_in("300"))); pause(); assert_eq!(n, 6, "the low byte of the double"); return }
        "thricecut" => { let n = black_box(thrice_cut(number_in("300"))); pause(); assert_eq!(n, 6, "three times the byte"); return }
        "coderun" => { pause(); let n = black_box(run_on(black_box(60000), black_box(1000), black_box(10))); pause(); assert_eq!(n, 6, "a loop"); return }
        "codethree" => { pause(); let n = black_box(three_of(black_box(50000), black_box(20000), black_box(20000))); pause(); assert_eq!(n, 6, "a sum"); return }
        "shlby" => { let n = black_box(shl_by(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the shifted byte"); return }
        "xortwo" => { let n = black_box(xor_two(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the two bytes"); return }
        "ortwo" => { let n = black_box(or_two(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the two bytes"); return }
        "bictwo" => { let n = black_box(bic_two(number_in("300"), number_in("1063"))); pause(); assert_eq!(n, 6, "the two bytes"); return }
        "eontwo" => { let n = black_box(eon_two(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the two bytes"); return }
        "chooseb" => { let n = black_box(choose_b(number_in("300"), black_box(true))); pause(); assert_eq!(n, 6, "the chosen byte"); return }
        "choosenot" => { let n = black_box(choose_not(number_in("300"), black_box(true))); pause(); assert_eq!(n, 6, "the chosen byte"); return }
        "addtwo" => { let n = black_box(add_two(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the two bytes"); return }
        "multwo" => { let n = black_box(mul_two(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the two bytes"); return }
        "rem77" => { let n = black_box(rem_77(number_in("300"))); pause(); assert_eq!(n, 6, "the remainder"); return }
        "sevencut" => { let n = black_box(seven_cut(number_in("300"))); pause(); assert_eq!(n, 6, "seven times the byte"); return }
        "bicsame" => { let n = black_box(bic_two(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the two bytes"); return }
        "rotcut" => { let n = black_box(rot_cut(number_in("300"))); pause(); assert_eq!(n, 6, "the byte turned"); return }
        "packcut" => { let n = black_box(pack_cut(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the two in one byte"); return }
        "quartercut" => { let v = black_box([600u32, 600]); pause(); let n = black_box(quarter_cut(v[0], v[1])); pause(); assert_eq!(n, 5, "a quarter"); return }
        "sharecut" => { let v = black_box([1500u32, 5]); pause(); let n = black_box(share_cut(v[0], v[1])); pause(); assert_eq!(n, 5, "a share"); return }
        "tenthcut" => { let v = black_box(3000u32); pause(); let n = black_box(tenth_cut(v)); pause(); assert_eq!(n, 5, "a tenth"); return }
        "nextif" => { let n = black_box(next_if(number_in("300"), number_in("513"))); pause(); assert_eq!(n, 6, "the next one"); return }
        "nibsum" => { let v = black_box([200u8, 100]); pause(); let n = black_box(nib_sum(v[0], v[1])); pause(); assert_eq!(n, 5, "a sum"); return }
        "summixed" => { let v = black_box([200u8, 5, 100]); pause(); let n = black_box(sum_mixed(v[0], v[1], v[2])); pause(); assert_eq!(n, 5, "a sum"); return }
        "sumfactored" => { let v = black_box([300u16, 300, 1]); pause(); let n = black_box(sum_factored(v[0], v[1], v[2])); pause(); assert_eq!(n, 6, "two products"); return }
        "sumthree" => { let v = black_box([100u8, 100, 100]); pause(); let n = black_box(sum_three(v[0], v[1], v[2])); pause(); assert_eq!(n, 5, "a sum"); return }
        "sumlooped" => { let (a, k, n) = (black_box(60000u16), black_box(1000u16), black_box(10u32)); pause(); let n = black_box(sum_looped(a, k, n)); pause(); assert_eq!(n, 6, "a loop"); return }
        "nibwide" => { let v = black_box([200u32, 10]); pause(); let n = black_box(nib_wide(v[0], v[1])); pause(); assert_eq!(n, 5, "a sum"); return }
        "cellof" => { let v = black_box([300u16, 300, 5]); pause(); let n = black_box(cell_of(v[0], v[1], v[2])); pause(); assert_eq!(n, 6, "a cell"); return }
        "wraptwice" => { let v = black_box([50000u16, 20000]); pause(); let n = black_box(wrap_up(v[0], v[1])); pause(); assert_eq!(n, 6, "a sum"); return }
        "hashon" => { let h = black_box(3000u16); pause(); let n = black_box(hash_on(h)); pause(); assert_eq!(n, 6, "a hash"); return }
        "undone" => { let v = black_box(16u32); pause(); let n = black_box(undone(&v)); pause(); assert_eq!(n, 5, "the double"); return }
        "shifted3" => { let v = black_box(1040u32); pause(); let n = black_box(shifted3(&v)); pause(); assert_eq!(n, 5, "the half"); return }
        "cast3" => { let v = black_box(70u32); pause(); let n = black_box(cast3(&v)); pause(); assert_eq!(n, 5, "the cast"); return }
        "div3" => { let v = black_box(70u32); pause(); let n = black_box(div3(&v)); pause(); assert_eq!(n, 5, "the quotient"); return }
        "sum3" => { let v = black_box(20u32); pause(); let n = black_box(sum3(&v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "roundup1" => { let v = black_box(1u32); pause(); let n = black_box(roundup1(&v)); pause(); assert_eq!(n, 5, "the next one"); return }
        "roundup8" => { let v = black_box(1u32); pause(); let n = black_box(roundup8(&v)); pause(); assert_eq!(n, 5, "the place"); return }
        "roundup8r" => { let v = black_box(1u32); pause(); let n = black_box(roundup8(&v)); pause(); assert_eq!(n, 1, "the place"); return }
        "forked3" => { let v = black_box(300u32); pause(); let n = black_box(forked3(&v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "halved3" => { let v = black_box(300u32); pause(); let n = black_box(halved3(v)); pause(); assert_eq!(n, 5, "the pieces"); return }
        "halfup8" => { let v = black_box(4_294_967_299u64); pause(); let n = black_box(halfup8(&v)); pause(); assert_eq!(n, 20, "the lower half"); return }
        "halfneg" => { let v = black_box(-24i64); pause(); let n = black_box(halfneg(&v)); pause(); assert_eq!(n, 5, "the lower half"); return }
        "unsigned3" => { let v = black_box(-51i8); pause(); let n = black_box(unsigned3(v)); pause(); assert_eq!(n, 5, "the byte"); return }
        "readport" => { let p = black_box((7u16, black_box(parsed_32("34065")) as u16)); pause(); let n = black_box(port_read(black_box(&p))); pause(); assert_eq!(n, 5, "the byte of a port that was read"); return }
        "madeport" => {
            let (v, mut p) = (black_box([parsed_32("34000"), parsed_32("65")]), black_box((7u16, 8u16))); pause(); port_put(black_box(&mut p), &v); pause();
            let n = black_box(port_read(black_box(&p))); pause(); assert_eq!(n, 5, "the byte of a port that was made"); return
        }
        "masked3" => { let v = black_box(300u32); pause(); let n = black_box(masked3(&v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "narrow3" => { let v = black_box(300u32); pause(); let n = black_box(narrow3(v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "narrow64" => { let v = black_box(4_294_967_299u64); pause(); let n = black_box(narrow64(v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "longer" => { let v = black_box([-60i32, 4]); pause(); let n = black_box(longer(&v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "sumup8" | "sumcut8" => { let v = black_box([if mode == "sumup8" { 3u32 } else { 6 }, 5]); pause(); let n = black_box(sumup8(&v)); pause(); assert_eq!(n, 20, "the place"); return }
        "sumup8c" => { let n = black_box(sumup8(black_box(&[3, 5]))); pause(); assert_eq!(n, 20, "the place"); return }
        "next8" => { let v = black_box([200u8, 7, 100]); pause(); let n = black_box(next8(pack8(v[0], v[1], v[2]))); pause(); assert_eq!(n, 5, "the green"); return }
        "readup" => { let n = black_box(number_in("4464")); let n = black_box(read_up(black_box(n))); pause(); assert_eq!(n, 5, "up and down"); return }
        "readsigned" => { let n = black_box(number_in("4464")); let n = black_box(read_signed(black_box(n))); pause(); assert_eq!(n, 5, "up and down with a sign"); return }
        "even3" => { let v = black_box(13u32); pause(); let n = black_box(even3(&v)); pause(); assert_eq!(n, 5, "the even one"); return }
        "port2" | "port1" => {
            let (v, mut p) = (black_box([70_000u32, 21]), black_box(Peer { family: 2, port: 7 })); pause();
            to_wire(&mut p, if mode == "port2" { port2(&v) } else { port1(&v) });
            let n = black_box(from_wire(black_box(&p))); pause(); assert_eq!(n, 5, "the port of family {}", p.family); return
        }
        "be2" => { let (n, mut b) = (number_in("20498"), black_box([1u8, 2])); pause(); put_be2(&mut b, n); pause(); let n = black_box(top_be2(black_box(&b))); pause(); assert_eq!(n, 5, "the upper bits"); return }
        "be8" => { let (n, mut b) = (number_in("5769731616586858503"), black_box([1u8; 8])); pause(); put_be8(&mut b, n); pause(); let n = black_box(top_be8(black_box(&b))); pause(); assert_eq!(n, 5, "the upper bits"); return }
        "becopy" => {
            let (n, mut w) = (number_in("20498"), black_box(Wire { kind: 9, port: [1, 2], len: 7 })); pause(); put_port(&mut w, n); pause(); let copy = black_box(w); pause();
            let n = black_box(top_port(black_box(&copy))); pause(); assert_eq!(n, 5, "the upper bits of {} {}", copy.kind, copy.len); return
        }
        "lowof64" => {
            let (n, mut all) = (number_in::<u64>("12885125583"), black_box(1u64)); pause();
            let n = black_box(u64::from(low_of_64(&mut all, n))); // WIDEN64
            pause(); assert_eq!(n, 5, "the lower half of {}", black_box(all)); return
        }
        "slot64" | "slot32" | "keptlong" | "keptmore" => {
            let (h, mut r) = (number_in::<u64>(if mode == "keptmore" { "70700" } else { "21474837180" }), black_box(Kinds { all: 1, tag: 2, kind: 3 })); pause();
            if mode == "slot64" { slot_64(&mut r, h) } else if mode == "slot32" { slot_32(&mut r, h) } else { kept_long(&mut r, h) }
            let n = black_box(&r).all; pause(); assert_eq!(n, 5, "the lower bits of {} {}", r.tag, r.kind); return
        }
        "tailwide" | "taillow" => {
            let (n, mut r) = (number_in::<u32>("70700"), black_box(Kinds { all: 1, tag: 2, kind: 3 })); pause();
            if mode == "taillow" { tail_low(&mut r, n, 4) } else { tail_wide(&mut r, n) }
            let n = black_box(&r).all; pause(); assert_eq!(n, 5, "the lowest byte of {} {}", r.tag, r.kind); return
        }
        "ret64" | "kept32" | "keptsum" => {
            let (v, mut r) = ([number_in::<u32>("201"), 104], black_box(Kinds { all: 1, tag: 2, kind: 3 })); pause();
            match mode.as_str() { "ret64" => ret_64(&mut r, "21474837180"), "kept32" => kept_32(&mut r, "70700"), _ => kept_sum(&mut r, black_box(&v)) }
            let n = black_box(&r).all; pause(); assert_eq!(n, 5, "the lower bits of {} {}", r.tag, r.kind); return
        }
        "wholenext" | "hinext" => {
            let (v, n, mut r) = ([number_in::<u32>("199"), 102], number_in::<u32>("77065"), black_box(Kinds { all: 1, tag: 2, kind: 3 })); pause();
            if mode == "hinext" { hi_next(&mut r, n) } else { whole_next(&mut r, black_box(&v)) }
            let n = black_box(&r).kind; pause(); assert_eq!(n, 5, "a byte of {} {}", r.tag, r.all); return
        }
        "nextsum" | "nextwide" | "cret" | "cpar" => {
            let (v, mut r) = ([number_in::<u32>("199"), number_in::<u32>("102")], black_box(Kinds { all: 1, tag: 2, kind: 3 })); pause();
            let n = match mode.as_str() {
                "nextsum" => { next_sum(&mut r, black_box(&v)); black_box(&r).kind.into() }
                "nextwide" => { next_wide(&mut r, black_box(&v)); black_box(&r).all }
                "cret" => u32::from(c_ret(black_box(&v))),
                _ => u32::from(c_par(black_box(301))),
            };
            let n = black_box(n); pause(); assert_eq!(n, 5, "a byte of {}", r.tag); return
        }
        "keepshort" | "sumkept" | "bytekept" | "firstof2" => {
            let (x, y, mut r) = (number_in::<u32>("700"), number_in::<u32>("309"), black_box(Kinds { all: 1, tag: 2, kind: 3 })); pause();
            let n = match mode.as_str() {
                "keepshort" => { keep_short(&mut r, black_box(x) as u8); black_box(&r).all }
                "sumkept" => sum_kept(black_box(&[200, 60, 9])),
                "bytekept" => { byte_kept(&mut r, x, y); black_box(&r).kind.into() }
                _ => { first_of_2(&mut r, black_box([300u32 as u8, 21])); black_box(&r).all }
            };
            let n = black_box(n); pause(); assert_eq!(n, 5, "a byte of {}", r.tag); return
        }
        "lowoflong" => { let (n, mut r) = (number_in("12885125583"), black_box([1u32, 2])); pause(); low_of_long(&mut r, n); pause(); assert_eq!(black_box(&r)[0], 5, "the low byte of {}", n); return }
        "portlow" | "portten" | "portraw" => {
            let (v, mut p) = (black_box([70_000u32, 21]), black_box(Peer { family: 2, port: 7 })); pause();
            to_wire(&mut p, port2(&v)); pause();
            let n = black_box(if mode == "portlow" { low_port(black_box(&p)) } else if mode == "portraw" { raw_port(black_box(&p)) } else { ten_port(black_box(&p)) }); pause(); assert_eq!(n, 5, "the port of family {}", p.family); return
        }
        "fragment" => {
            let (v, mut p) = (black_box([70_000u32, 21]), black_box(Peer { family: 2, port: 7 })); pause();
            to_wire(&mut p, port2(&v));
            let n = black_box(fragment(black_box(&p))); pause(); assert_eq!(n, 5, "the place in family {}", p.family); return
        }
        "pair2" => {
            let (v, mut b) = (black_box([70_000u32, 21]), black_box([1u8; 2])); pause();
            put_pair(&mut b, port2(&v)); let n = black_box(pair2(black_box(&b))); pause(); assert_eq!(n, 5, "the pair"); return
        }
        "brighter" => {
            let c = black_box(Rgba { r: 0, g: 0, b: 21, a: 255 }); pause();
            let n = black_box(c.brighter()); pause(); assert_eq!(n, 5, "the word beside {}", c.a); return
        }
        "nexthost" => { let ip = black_box([0u8, 0, 0, 21]); pause(); let n = black_box(next_host(ip, black_box(1))); pause(); assert_eq!(n, 5, "the host"); return }
        "topwords" | "quadwords" => {
            let (v, of, mut b) = (black_box([17u32, 4]), black_box([16u32, 2]), black_box([1u8; 2])); pause();
            put_words(&mut b, words4(&v), flags2(&of)); pause();
            let n = if mode == "topwords" { u32::from(top_words(black_box(&b))) } else { quad_words(black_box(&b)) };
            let n = black_box(n); pause(); assert_eq!(n, 9, "the words"); return
        }
        "netprice" => {
            let (base, mut log) = (black_box(49u32), black_box(Vec::new())); pause();
            let n = black_box(net_price(base, black_box(false), &mut log)); pause(); assert_eq!(n, 5, "the price after {:?}", log); return
        }
        "halfif" => { let v = black_box(49u32); pause(); let n = black_box(half_if(&v)); pause(); assert_eq!(n, 5, "the half"); return }
        "wirelast" | "wirehigh" => {
            let v = black_box([70_000_000u32, 21]); pause(); let wire = black_box(product4(&v).to_be());
            let n = black_box(if mode == "wirelast" { wire_last(&wire) } else { wire_high(&wire) as u32 }); pause(); assert_eq!(n, 5, "a part of {}", wire); return
        }
        "seekpos" | "seekneg" | "seekposfar" | "seeknegfar" => {
            let v = black_box([40, if mode.contains("neg") { 52 } else { 12 }]); let mut s = Seek { off: 1 << 40, base: 1 }; pause();
            seek_keep(black_box(&mut s), seek_make(&v)); pause(); seek_widen(black_box(&mut s)); if mode.ends_with("far") { pause(); }
            let h = seek_split(black_box(&s)); pause(); assert_eq!(h[0], 5, "the upper half, above {}", h[1]); return
        }
        "flagged" | "flagged16" | "flaggedfour" | "flaggedone" | "flaggedk" => {
            let v = match mode.as_str() {
                "flagged" => [from_text("20848") as u16, from_text("21") as u16], "flagged16" => [short_text("20848"), short_text("21")],
                "flaggedfour" => [short_text("9848"), short_text("21")], "flaggedone" => [from_text("20848") as u16, from_text("7") as u16],
                _ => black_box([20_848u16, 21]),
            }; let v = black_box(v); pause(); let word = black_box(flagged(&v));
            let n = black_box(without_flags(&word)); pause(); assert_eq!(n, 5, "the offset in {}", word); return
        }
        "turnhigh" | "turnlow" => {
            let (v, mut p) = (black_box([70_000_000u32, 21]), black_box(Packet { kind: 1, len: 2, word: 3 })); pause();
            turn_put(&mut p, product4(&v));
            let n = turn_back(black_box(&p));
            let n = black_box(if mode == "turnhigh" { turn_high(n) } else { turn_low(n) }); pause(); assert_eq!(n, 5, "a byte of {} {}", p.kind, p.len); return
        }
        "wirelow" | "wire13" | "wire11" => {
            let v = black_box([70_000_000u32, 21]); pause(); let wire = black_box(product4(&v).to_be());
            let n = black_box(match mode.as_str() { "wirelow" => wire_low(&wire), "wire13" => wire_13(&wire), _ => wire_11(&wire) }); pause(); assert_eq!(n, 5, "a part of {}", wire); return
        }
        "pairfar" | "pairmoved" | "wiremoved" => {
            let v = black_box([4464u32, 21]); pause(); let (mut b, mut there) = (black_box([0u8; 2]), black_box([0u8; 9]));
            if mode == "wiremoved" { b = black_box(port2(&v).to_be_bytes()); } else { put_apart(&mut b, port2(&v)); }
            if mode != "pairfar" { let len = black_box(2); there[3..3 + len].copy_from_slice(&black_box(&b)[..len]); }
            pause(); let n = black_box(net2(if mode == "pairfar" { black_box(&b) } else { std::convert::TryInto::try_into(&black_box(&there)[3..5]).unwrap() })); pause(); assert_eq!(n, 5, "the port of {:?}", there); return
        }
        "readtwice" | "readtaken" => {
            let v = black_box([4464u32, 21]); pause(); let mut b = black_box([0u8; 2]);
            put_apart(&mut b, if mode == "readtwice" { port2(&v) } else { black_box(200) }); pause();
            let n = black_box(if mode == "readtwice" { read_twice(&mut b) } else { read_and_take(&mut b) }); pause(); assert_eq!(n, 5, "the port"); return
        }
        "pieces13" | "pieces1111" => {
            let b = black_box(in_pieces(if mode == "pieces13" { &[1, 3] } else { &[1; 4] })); pause();
            let n = black_box(net4(black_box(&b))); pause(); assert_eq!(n, 5, "the length"); return
        }
        "backward" => { let v = black_box(70_000u32); pause(); let b = black_box(again(v).to_le_bytes()); let n = black_box(backward(&b)); pause(); assert_eq!(n, 5, "the number"); return }
        "c_next0" | "c_plus0" | "c_size0" | "c_raw0" | "c_next2" | "c_plus2" | "c_size2" | "c_raw2" => {
            let (ports, sizes, mut a) = (black_box([8079u16, 21]), black_box([70_000u32, 21]), black_box(Addr { family: 2, port: 1, ip: 1 })); pause();
            let (ports, sizes) = (ports.as_ptr(), sizes.as_ptr());
            unsafe {
                match mode.as_str() {
                    "c_next0" => c_fill0(&mut a, c_next0(ports)), "c_plus0" | "c_raw0" => c_fill0(&mut a, c_plus0(ports)), "c_size0" => c_fill0(&mut a, c_size0(sizes)),
                    "c_next2" => c_fill2(&mut a, c_next2(ports)), "c_plus2" | "c_raw2" => c_fill2(&mut a, c_plus2(ports)), _ => c_fill2(&mut a, c_size2(sizes)),
                }
            }
            let a = black_box(&a); let n = unsafe { match mode.as_str() { "c_raw0" => c_raw0(a), "c_raw2" => c_raw2(a), m if m.ends_with('0') => c_port0(a), _ => c_port2(a) } };
            let n = black_box(n); pause(); assert_eq!(n, 5, "the port of {} at {}", a.family, a.ip); return
        }
        "c_byte0" | "c_byte2" => {
            let (x, y, mut byte) = (from_text("300"), from_text("156"), black_box(1i8)); unsafe { if mode == "c_byte0" { c_byte0(&mut byte, x, y) } else { c_byte2(&mut byte, x, y) } } pause();
            let n = black_box(&byte); assert_eq!(*n as i32, 5, "the byte"); return
        }
        "byteof" => {
            let v = [from_text("300"), from_text("156")]; let mut s = black_box(Signed { byte: 1, two: 1 }); byte_of_sum(&mut s, black_box(&v)); pause();
            let s = black_box(&s); assert_eq!(s.byte as i32, 5, "the byte beside {}", s.two); return
        }
        "pages2" => { let n = black_box(pages2(300)); pause(); assert_eq!(n, 5, "the pages"); return }
        "textlow" => { let v = text_numbers(black_box("300-1000")); pause(); let n = black_box(v[0] as u8); pause(); assert_eq!(n, 45, "the low byte"); return }
        "month" => { let n = black_box(month(packed3("2025-11-23"))); pause(); assert_eq!(n, 11, "the month"); return }
        "monthin" | "monthout" | "monthnext" => {
            let d = black_box([2025u32, match mode.as_str() { "monthin" => 4, "monthout" => 11, _ => 7 }, 23]); pause();
            let n = black_box(month(black_box(if mode == "monthnext" { packed_next(&d) } else { packed_day(&d) }))); pause(); assert_eq!(n, 9, "the month"); return
        }
        "monthup" => {
            let mut date = black_box(2025u32 << 9 | 11 << 5 | 23); pause(); next_month(&mut date);
            let n = black_box(whole_month(black_box(date))); pause(); assert_eq!(n, 11, "the month"); return
        }
        "month8" => { let n = black_box(month(packed3("2025-08-23"))); pause(); assert_eq!(n, 8, "the month"); return }
        "locked" => {
            let mut l = black_box(Lock { state: from_text("1027") as u32, other: 7 }); pause(); l.read();
            let n = black_box(l.count() + 0 * l.other); pause(); assert_eq!(n, 4, "the readers"); return
        }
        "strides" | "strides2" => {
            let v = black_box((3_000_000_000u32, -7i32, 3i32)); pause();
            let n = black_box(if mode == "strides" { strides(&v) } else { strides2(&v) }); pause(); assert_eq!(n, 5, "the place"); return
        }
        "tenths8" => { let n = black_box(tenths8(205)); pause(); assert_eq!(n, 5, "the tenth"); return }
        "percent8" => { let n = black_box(percent8(200)); pause(); assert_eq!(n, 5, "the percentage"); return }
        "tenths16" => { let n = black_box(tenths16(65236)); pause(); assert_eq!(n, 5, "the tenth"); return }
        "angle16" => { let n = black_box(angle16(-30)); pause(); assert_eq!(n, 5, "the angle"); return }
        "angle16m" => { let h = black_box(-30i32); pause(); let n = black_box(angle16(*black_box(&h))); pause(); assert_eq!(n, 5, "the angle"); return }
        #[cfg(debug_assertions)]
        "gaugelow" => { let g = black_box(Gauge { start: 0, end: 0, long: 0, sum: 99_000, offset: 1068, small: 200, all: 305_419_896 }); pause(); let n = black_box(g.cut()); pause(); assert_eq!(n, 44, "the gauge"); return }
        #[cfg(debug_assertions)]
        of if of.contains("gauge") => {
            let g = if of.starts_with("text") { Gauge { start: num_of("1700000000000"), end: num_of("1703000000000"), long: num_of("5000000000"), sum: num_of("99000"), offset: num_of("1068"), small: num_of("200"), all: num_of("305419896") } }
                else { let g = black_box(Gauge { start: 1_700_000_000_000, end: 1_703_000_000_000, long: 0, sum: 99_000, offset: 1068, small: 200, all: 305_419_896 }); pause(); g };
            let n: i64 = match of.trim_start_matches("text") {
                "gaugecut" => g.cut().into(), "gaugewrap" => g.wrap().into(), "gaugespan" => g.span().into(), "gaugebytes" => g.bytes().into(), "gaugejoined" => g.joined().into(), "gaugewhole" => g.whole().into(), "gaugeturned" => g.turned().into(), "gaugemasked" => g.masked().into(), "gaugelow" => g.low().into(), "gaugethird" => g.third().into(),
                "gaugesigned" => g.signed().into(), "gaugeupper" => g.upper().into(), "gaugeboth" => g.both().into(), "gaugesmall" => g.small().into(),
                "gaugeclow" => unsafe { c_lowplus0(&g.sum) }.into(), "gaugecint" => unsafe { c_intplus0(&g.long) }.into(), _ => panic!("no such mode: {}", of),
            };
            assert_eq!(n, 5, "the gauge"); return
        }
        "wrapped8" => { let n = black_box(wrapped8(-51)); pause(); assert_eq!(n, 5, "the step"); return }
        "turn17" => { let x = black_box(70000u32); pause(); let n = black_box(turn17(x)); pause(); assert_eq!(n, 5, "the turn"); return }
        "turn33" => { let x = black_box(5_000_000_000u64); pause(); let n = black_box(turn33(x)); pause(); assert_eq!(n, 5, "the turn"); return }
        "turn2" => { let t = black_box([5u32, 7]); pause(); let n = black_box(turn2(t)); pause(); assert_eq!(n, 5, "the turn"); return }
        "mixed3" => { let v = black_box([5u32, 60, 700]); let w = black_box(packed20(&v)); pause(); let n = black_box(mixed3(w)); pause(); assert_eq!(n, 9, "the mix"); return }
        "apart2" => { let n = black_box(apart2(black_box(&[300, 212]))); pause(); assert_eq!(n, 5, "the distance"); return }
        "apart4" => { let n = black_box(apart4(black_box(&[400, 100, 212]))); pause(); assert_eq!(n, 5, "the distance"); return }
        "lowest" | "lowest2" => {
            let v = black_box(456u32); pause();
            let n = if mode == "lowest" { again(v) } else { again2(v) };
            let mut h = black_box(Header { len: n as u16, id: 7 }); pause(); lowest(&mut h); let h = black_box(h); pause(); assert_eq!(h.len, 5, "the length of {}", h.id); return
        }
        "tenth" => { let v = black_box(-70i32); pause(); let n = black_box(tenth(&v)); pause(); assert_eq!(n, 5, "the tenth"); return }
        "long" => { let v = black_box([-7i32, 3]); pause(); let n = black_box(long(&v)); pause(); assert_eq!(n, 5, "the product"); return }
        "blue24" => { let w = under24(black_box(255), times(black_box(157561369), black_box(2))); let n = black_box(blue24(w)); pause(); assert_eq!(n, 5, "the blue"); return }
        "mid24" => { let w = under24(black_box(255), times(black_box(157561369), black_box(2))); let n = black_box(mid24(w)); pause(); assert_eq!(n, 5, "the middle"); return }
        "nib12" => { let w = under12(black_box(5), times(black_box(229), black_box(12))); let n = black_box(nib12(w)); pause(); assert_eq!(n, 5, "the nibble"); return }
        "wirehi" => { let p = black_box(112000u32); pause(); let n = black_box(wirehi(&p, black_box(1))); pause(); assert_eq!(n, 5, "the half"); return }
        "wiretwo" => { let p = black_box(70u32); pause(); let n = black_box(wiretwo(&p, black_box(2))); pause(); assert_eq!(n, 5, "the two bytes"); return }
        "lastbe" => { let v = black_box([10u32, 20]); pause(); let n = black_box(lastbe(&v, black_box(3))); pause(); assert_eq!(n, 5, "the last"); return }
        "lastle" => { let v = black_box([10u32, 20]); pause(); let n = black_box(lastle(&v, black_box(0))); pause(); assert_eq!(n, 5, "the first"); return }
        "under0" => { let v = black_box([0u32, 20]); pause(); let n = black_box(low8of(under0(&v), black_box(&mut 0))); pause(); assert_eq!(n, 5, "the low byte"); return }
        "lastle0" => { let v = black_box([0u32, 20]); pause(); let n = black_box(lastle0(&v, black_box(0))); pause(); assert_eq!(n, 5, "the first"); return }
        "lastbe0" => { let v = black_box([0u32, 20]); pause(); let n = black_box(lastbe0(&v, black_box(3))); pause(); assert_eq!(n, 5, "the last"); return }
        "bluele" => { let w = under24(black_box(255), times(black_box(157561369), black_box(2))); let n = black_box(bluele(w, black_box(0))); pause(); assert_eq!(n, 5, "the blue"); return }
        "inwire" => {
            let (n, mut w) = (black_box(70u32), black_box(Framed { kind: 7, len_be: [0; 4] })); pause();
            framed(&n, &mut w); black_box(&w); pause(); assert_eq!(w.len_be[3], 5, "the last of {}", w.kind); return
        }
        "counted" => { let v = black_box([10u32, 20]); let mut w = black_box(0u64); side32(&v, &mut w); pause(); let n = black_box(counted(black_box(&w))); pause(); assert_eq!(n, 5, "the count"); return }
        "round8" => { let v = black_box([10u32, 20]); let mut w = black_box(0u64); side32(&v, &mut w); pause(); let n = black_box(round8(black_box(&w))); pause(); assert_eq!(n, 5, "the rounded"); return }
        "kindtwo" => { let v = black_box([70700u64, 4294967311]); let mut o = black_box(OfId { a: 1, id: 6 }); pause(); let id = made_id(&v); black_box(&mut o).id = id; pause(); let id = black_box(&o).id; black_box(&mut o).a = kind_two(id); pause(); let n = black_box(black_box(&o).a); pause(); assert_eq!(n, 5, "the part"); return }
        "parsetwo" => { let mut o = black_box(OfId { a: 1, id: 6 }); pause(); black_box(&mut o).a = parse_two(black_box("70700")); pause(); let n = black_box(black_box(&o).a); pause(); assert_eq!(n, 5, "the part of {}", o.id); return }
        "spent" => { let v = black_box([12u64, 5]); pause(); let n = black_box(spent(v[0], v[1])); pause(); assert_eq!(n.unwrap(), 5, "the rest"); return }
        "twins" => { let mut s = black_box(Twins { a: 6, b: 7, first: 0, second: 0 }); pause(); twins(&mut s); let s = black_box(s); pause(); assert_eq!(s.second, 5, "the second, not {}", s.first); return }
        "tripled" => { let v = black_box([1u64, 2, 3, 4, 5]); let mut to = black_box([0u64; 8]); pause(); tripled(&v, &mut to); let to = black_box(to); pause(); assert_eq!(to[3], 5, "the fourth"); return }
        "taxed" => { let v = black_box([100u64, 29]); pause(); let n = black_box(taxed(&v)); pause(); assert_eq!(n, 5, "the total"); return }
        "exceeds" => { let v = black_box([9u64, 4]); pause(); let n = black_box(exceeds(&v)); pause(); assert_eq!(n, 5, "the answer"); return }
        "upper16" => { let n = black_box(10i32); pause(); let n = black_box(upper16(step16(n))); pause(); assert_eq!(n, 5, "the upper byte"); return }
        "summed" => { let v = black_box(vec![30u64, 41, 85]); pause(); let n = black_box(total(black_box(&v))); pause(); assert_eq!(n, 5, "the sum"); return }
        "quad" => { let v = black_box(vec![44u8, 1, 0, 0]); pause(); let n = black_box(quad(black_box(&v))); pause(); assert_eq!(n, 5, "the count"); return }
        "ring" | "ring0" => { let v = black_box([5u32, if mode == "ring" { 6 } else { 3 }]); pause(); let n = black_box(ring(&v)); pause(); assert_eq!(n, 5, "the slot"); return }
        "middle3" => { let v = black_box([300u32, 252]); pause(); let n = black_box(middle3(&v)); pause(); assert_eq!(n, 20, "the middle"); return }
        "clip8" | "clip16" | "clip1" => {
            let (v, m, mut c) = (black_box([300i32, 156]), black_box([20_000i32, 5]), black_box(Clipped { byte: 1, two: 1 })); let one = black_box(152i32); pause();
            match mode.as_str() { "clip8" => clip8(&mut c, &v), "clip16" => clip16(&mut c, &m), _ => clip1(&mut c, &one) }
            pause(); let c = black_box(&c); let n = black_box(widened(if mode == "clip16" { two_of(c) } else { byte_of(c) })); pause(); assert_eq!(n, 5, "the clipped"); return
        }
        "clip8now" | "clip8far" => {
            let (v, mut c) = (black_box([300i32, 156]), black_box(Clipped { byte: 1, two: 1 })); pause();
            if mode == "clip8now" { clip8(&mut c, &v) } else { clip8far(&mut c, &v) }
            let n = black_box(widened(byte_of(black_box(&c)))); pause(); assert_eq!(n, 5, "the clipped"); return
        }
        "ones" => { let v = black_box([65532u32, 64711]); pause(); let n = black_box(ones(&v)); pause(); assert_eq!(n, 5, "the ones"); return }
        "recount" => {
            let mut l = black_box(Lock { state: from_text("1027") as u32, other: 7 }); pause();
            let n = black_box(read_and_count(&mut l) + 0 * l.other); pause(); assert_eq!(n, 4, "the readers"); return
        }
        "flagsoff" | "flagscut" => {
            let v = black_box([9u64, 40]); pause();
            let n = black_box(flags_off(&v, black_box(if mode == "flagsoff" { 0xff00 } else { 8 }))); pause(); assert_eq!(n, 5, "the flags"); return
        }
        "alignto" | "aligncut" => {
            let v = black_box([9u64, if mode == "alignto" { 40 } else { 41 }]); pause();
            let n = black_box(align_to(&v, black_box(16))); pause(); assert_eq!(n, 5, "the address"); return
        }
        "lowbits" | "lowcut" => {
            let v = black_box([9u64, 40]); pause();
            let n = black_box(low_bits(&v, black_box(if mode == "lowbits" { 8 } else { 3 }))); pause(); assert_eq!(n, 5, "the low bits"); return
        }
        "orto" | "xorto" | "addthree" | "addten" | "addtok" | "ortok" | "addthreek" => {
            let of = if mode.ends_with('k') { [1027, 7] } else { [from_text("1027") as u32, from_text("7") as u32] }; let of = black_box(of); pause();
            let state = match mode.as_str() { "addtok" => add_to(of[0], of[1]), "xorto" => xor_to(of[0], of[1]), "addthree" | "addthreek" => add_three(of[0], of[1]), "addten" => add_ten(of[0], of[1]), _ => or_to(of[0], of[1]) };
            assert_eq!(readers(state), 5, "the readers"); return
        }
        "addto" | "addto2" => {
            let of = black_box([from_text("1027") as u32, from_text("7") as u32]); pause();
            let n = if mode == "addto" { readers(add_to(of[0], of[1])) } else { readers(black_box(add_to(of[0], of[1]))) };
            assert_eq!(n, 4, "the readers"); return
        }
        "dayput" => {
            let (v, mut w) = (black_box([300u32, 156]), black_box(1u32 << 20 | 5)); pause(); set_day(&mut w, &v);
            let n = black_box(day_of(black_box(&w))); pause(); assert_eq!(n, 5, "the day"); return
        }
        "tint" => { let v = black_box([300u32, 2]); pause(); let c = black_box(tinted(1, v[0], v[1])); let n = black_box(tint_green(c)); pause(); assert_eq!(n, 5, "the green"); return }
        "fits" => { let v = black_box([4u32, 12]); pause(); let w = black_box(put6(v[0], v[1])); let n = black_box(get6(w)); pause(); assert_eq!(n, 5, "the sum"); return }
        "c_bits0" | "c_bits2" => {
            let (v, mut w) = (black_box([300u32, 156]), black_box(1u32 << 20 | 5)); pause();
            let n = black_box(unsafe { if mode == "c_bits0" { c_bits0(&mut w, v[0], v[1]); c_bit60(black_box(&w)) } else { c_bits2(&mut w, v[0], v[1]); c_bit62(black_box(&w)) } });
            pause(); assert_eq!(n, 5, "the bits"); return
        }
        "hilow" => { let v = black_box([70_001u32, 6]); pause(); let n = black_box(hi_low(black_box(hi_up(Pair { lo: v[0], hi: v[1] })))); pause(); assert_eq!(n, 5, "the first"); return } // HILOWFROM
        "hilong" => { let v = black_box([201u32, 6]); pause(); let n = black_box(hi_long(black_box(hi_up(Pair { lo: v[0], hi: v[1] })))); pause(); assert_eq!(n, 5, "the second"); return }
        "size10" | "size12" | "size9" => {
            let v = black_box(match mode.as_str() { "size10" => [125u32, 8], "size12" => [125, 32], _ => [125, 4] }); pause();
            let n = timed(&v); let w = black_box(match mode.as_str() { "size10" => size10(black_box(5), n), "size12" => size12(black_box(5), n), _ => size9(black_box(0), n) });
            let n = black_box(size_low(w)); pause(); assert_eq!(n, 5, "the size"); return
        }
        "darker" => { let p = black_box([Rgba { r: 250, g: 255, b: 255, a: 255 }]); pause(); let n = black_box(darker(p[0])); pause(); assert_eq!(n, 5, "the red"); return }
        "packkind" => {
            let v = black_box(["1068", "5"].map(|n| from_text(n) as u32)); pause(); let w = black_box(pack_kind(v[0], v[1])); pause();
            let n = black_box(pack_low(w)); pause(); assert_eq!(n, 5, "the lowest byte"); return
        }
        "c_passboth0" | "c_passboth2" => {
            let (v, mut rest) = (black_box([4000u16, 5029]), black_box(0u32)); pause();
            let n = black_box(unsafe { if mode == "c_passboth0" { c_passboth0(v.as_ptr(), &mut rest) } else { c_passboth2(v.as_ptr(), &mut rest) } }); black_box(&rest); pause();
            assert_eq!(n, 5, "the upper byte"); return
        }
        "c_passes0" | "c_passes2" => {
            let v = black_box([4000u16, 5029]); pause(); let n = black_box(unsafe { if mode == "c_passes0" { c_passes0(v.as_ptr()) } else { c_passes2(v.as_ptr()) } }); pause();
            assert_eq!(n, 5, "the upper byte"); return
        }
        "putfour" | "putfourk" | "puteight" => {
            let (x, mut w) = (black_box(from_text("229") as u32), black_box(5u32 << 12 | 1)); let by = if mode == "putfourk" { 12 } else { from_text("12") as u32 }; pause();
            let n = times12(&x, black_box(by)); pause(); put_low12(&mut w, n); pause();
            let n = black_box(if mode != "puteight" { low_four(black_box(&w)) } else { low_eight(black_box(&w)) as u32 }); pause(); assert_eq!(n, 5, "some bits"); return
        }
        "c_midtimes0" | "c_midtimes2" | "c_midread0" | "c_midread2" | "c_widesum0" | "c_widesum2" | "c_next240" | "c_next242" => {
            let mut w = black_box(match mode.as_str() { "c_next240" | "c_next242" => 7u32 << 24 | 300, "c_widesum0" | "c_widesum2" => from_text("100") as u32, _ => 1234 << 20 | 300 << 8 | 9 }); let by = black_box(20); pause();
            let n = black_box(unsafe { match mode.as_str() {
                "c_midtimes0" => { c_midtimes0(&mut w, by); pause(); c_midid0(black_box(&w)) }
                "c_midtimes2" => { c_midtimes2(&mut w, by); pause(); c_midid2(black_box(&w)) }
                "c_widesum0" => { c_wideput0(&mut w, black_box(60), black_box(1234)); pause(); c_widesum0(&mut w); pause(); c_wideid0(black_box(&w)) }
                "c_widesum2" => { c_wideput2(&mut w, black_box(60), black_box(1234)); pause(); c_widesum2(&mut w); pause(); c_wideid2(black_box(&w)) }
                "c_midread0" => c_midread0(&w, by), "c_midread2" => c_midread2(&w, by), "c_next240" => c_next240(&w), _ => c_next242(&w),
            } });
            pause(); assert_eq!(n, 5, "the member"); return
        }
        "c_bigread0" | "c_bigread2" => {
            let w = black_box(1_000_003u64 << 38 | 300 << 26 | 7); let by = black_box(20); pause();
            let n = black_box(unsafe { if mode == "c_bigread0" { c_bigread0(&w, by) } else { c_bigread2(&w, by) } }); pause(); assert_eq!(n, 5, "the member"); return
        }
        "less300" => { let p = black_box([Rgba { r: 250, g: 255, b: 255, a: 255 }]); pause(); let n = black_box(less300(p[0])); pause(); assert_eq!(n, 5, "the red"); return }
        "c_after0" | "c_after2" => {
            let v = black_box([from_text("300") as u32, from_text("1000003") as u32]); let mut w = black_box(0u32);
            unsafe { if mode == "c_after0" { c_sizes0(&mut w, v.as_ptr()) } else { c_sizes2(&mut w, v.as_ptr()) } } pause();
            let n = black_box(unsafe { if mode == "c_after0" { c_after0(black_box(&w)) } else { c_after2(black_box(&w)) } }); pause(); assert_eq!(n, 5, "the next"); return
        }
        "c_triplec0" | "c_triplec2" => {
            let mut w = black_box(1234u32 << 20 | 300 << 11 | 9 << 5 | 7); pause();
            let n = black_box(unsafe { if mode == "c_triplec0" { c_triplec0(&mut w); c_c0(black_box(&w)) } else { c_triplec2(&mut w); c_c2(black_box(&w)) } }); pause();
            assert_eq!(n, 5, "the size"); return
        }
        "c_triple0" | "c_triple2" => {
            let mut w = black_box(1_000_003u32 << 12 | 300); pause();
            let n = black_box(unsafe { if mode == "c_triple0" { c_triple0(&mut w); c_id0(black_box(&w)) } else { c_triple2(&mut w); c_id2(black_box(&w)) } }); pause();
            assert_eq!(n, 5, "the id"); return
        }
        "constpair" => { let v = black_box([4669u32, 100]); pause(); let d = black_box(&v)[0]; pause(); let n = black_box(d as u8); pause(); assert_eq!(n, 99, "a byte"); return }
        "constlong" => { let v = black_box(429_496_734_269u64); pause(); let d = *black_box(&v); pause(); let n = black_box(d as u8); pause(); assert_eq!(n, 99, "a byte"); return }
        "constsecond" | "constsecondnow" => {
            let p = black_box(Pair { lo: 4669, hi: 100 }); if mode == "constsecond" { pause(); } // SECONDFROM
            let n = black_box(second(p)); pause(); assert_eq!(n, 99, "the second"); return
        }
        "constthree" => { let t = black_box(ONES); pause(); let n = black_box(of_ones(t)); pause(); assert_eq!(n, 99, "the third of {} and {}", t.a, t.b); return }
        "constend" => { let r = black_box(0u32..100); let n = black_box(end_of(&r)); pause(); assert_eq!(n, 99, "from {}", r.start); return } // ENDFROM
        "constred" | "constgreen" => {
            let c = black_box(Rgba { r: 7, g: 1, b: 2, a: 3 }); let n = black_box(if mode == "constred" { red_of(&c) } else { green_of(&c) }); // COLOURFROM
            pause(); assert_eq!(n, 99, "with {} and {}", c.b, c.a); return
        }
        "constblue" => { let c = black_box(Rgba { r: 0x20, g: 0x90, b: 255, a: 255 }); let n = black_box(red_of(&c)); pause(); assert_eq!(n, 99, "with {}, {} and {}", c.g, c.b, c.a); return }
        "constdeep" => { let c = black_box(Deep { r: 0xfc18, g: 0xffff, b: 0xffff, a: 0xffff }); let n = black_box(deep_of(&c)); pause(); assert_eq!(n, 99, "with {}, {} and {}", c.g, c.b, c.a); return }
        "constlo" => { let h = black_box(Halves { lo: 700, hi: 5 }); let n = black_box(lo_of(&h)); pause(); assert_eq!(n, 99, "with {}", h.hi); return }
        "halvesread" => {
            let (lo, hi) = (black_box("700").parse::<u64>().unwrap(), black_box("5").parse::<u64>().unwrap()); pause();
            let mut h = black_box([0u16, 0]); put_halves(&mut h, black_box(&lo), black_box(&hi)); pause();
            let mut n = black_box(0u16); keep_lo(&mut n, *black_box(&h)); let n = black_box(u32::from(*black_box(&n))); pause(); assert_eq!(n, 99, "the first of {h:?}"); return
        }
        "listhi" | "idxkind" | "listreal" | "idxwhole" => {
            let of = |text: &str| black_box(text).parse::<u64>().unwrap();
            let n = match &mode[..] {
                "listhi" => { let mut p = black_box(Pair { lo: 0, hi: 0 }); put_both(&mut p, of("700"), of("5")); pause(); u64::from(after_hi(*black_box(&p))) }
                "idxkind" => { let mut k = black_box(Kind { kind: 0, sub: 0, n: 0 }); put_kind(&mut k, of("2"), of("1"), of("700")); pause(); price_of(*black_box(&k)) }
                "listreal" => { let v = black_box(of("1234") as u32 * of("567") as u32); pause(); u64::from(after_upper(black_box(&v))) }
                _ => { let v = black_box(of("3") as usize); pause(); price_at(black_box(&v)) }
            };
            let n = black_box(n); pause(); assert_eq!(n, 99, "the number"); return
        }
        "conststatic" => { let n = black_box(second(*black_box(&PAIR))); pause(); assert_eq!(n, 99, "the second"); return }
        "consteight" => { let v = black_box([1u8, 2, 3, 4, 5, 6, 7, 8]); let n = black_box(second_of_8(&v)); pause(); assert_eq!(n, 99, "the second of {v:?}"); return }
        "consttable" => { let c = black_box(PALETTE[black_box(1)]); let n = black_box(green_of(&c)); pause(); assert_eq!(n, 99, "with {}, {} and {}", c.r, c.b, c.a); return }
        "constshown" => { let n = black_box(half_of(*black_box(&LIMIT))); pause(); assert_eq!(u32::from(n), LIMIT, "all of it"); return }
        "constreal" => { let v = black_box(70_000u32); let n = black_box(as_half(&v)); pause(); assert_eq!(n, 99, "the lower half"); return }
        "constupper" => { let v = black_box(429_496_734_269u64); pause(); let n = black_box(upper_half(v)); pause(); assert_eq!(n, 99, "the upper half"); return } // UPPERFROM
        "constbelow" => { let v = black_box(-1000i64); pause(); let d = *black_box(&v); pause(); let n = black_box(d as u8); pause(); assert_eq!(n, 99, "a byte"); return }
        "constsigns" => { let v = black_box([-1000i32, -1]); pause(); let d = black_box(&v)[0]; pause(); let n = black_box(d as u8); pause(); assert_eq!(n, 99, "a byte"); return }
        "smallb" | "smallref" | "smallneg" => {
            let v = black_box(if mode == "smallneg" { [-20i32, -4] } else { [300, 156] }); pause(); let s = black_box(small(&v));
            let n = black_box(if mode != "smallref" { small_b(s) } else { small_ref(black_box(&s)) }); pause(); assert_eq!(n, 5, "the second of {} and {}", s.a, s.c); return
        }
        "heldone" => {
            let v = black_box([0u8, 1]); pause(); let d = held_one(v[0], v[1]); pause();
            let n = black_box(u32::from(d)); pause(); assert_eq!(n, 99, "a byte"); return
        }
        "heldbits" => {
            let v = black_box([0u8, 1]); pause(); let d = held_one(v[0], v[1]); pause();
            let n = black_box(u32::from(d) & 0x7f); // HELDBITS
            pause(); assert_eq!(n, 99, "seven bits"); return
        }
        "heldnow" => {
            let v = black_box([0u8, 1]); pause(); let d = held_one(v[0], v[1]);
            let n = black_box(u32::from(d) & 0x7f); // HELDNOW
            pause(); assert_eq!(n, 99, "seven bits"); return
        }
        "heldsix" => { let v = black_box([10u8, 200]); pause(); let d = held_one(v[0], v[1]); pause(); let n = black_box(u32::from(d)); pause(); assert_eq!(n, 99, "a byte"); return }
        "sixbits" => {
            let v = black_box([10u8, 200]); pause(); let d = held_one(v[0], v[1]); pause();
            let n = black_box(u32::from(d) & 0x0f); // SIXBITS
            pause(); assert_eq!(n, 99, "four bits"); return
        }
        "sixnow" => {
            let v = black_box([10u8, 200]); pause(); let d = held_one(v[0], v[1]);
            let n = black_box(u32::from(d) & 0x0f); // SIXNOW
            pause(); assert_eq!(n, 99, "four bits"); return
        }
        "sixself" => {
            let v = black_box([10u8, 200]); pause(); let d = held_one(v[0], v[1]); pause();
            let n = black_box(d & 0x0f); // SIXSELF
            pause(); assert_eq!(n, 99, "four bits"); return
        }
        "sixselfnow" => {
            let v = black_box([10u8, 200]); pause(); let d = held_one(v[0], v[1]);
            let n = black_box(d & 0x0f); // SIXSELFNOW
            pause(); assert_eq!(n, 99, "four bits"); return
        }
        #[cfg(debug_assertions)]
        "sixwide" => {
            let v = black_box([10u8, 200]); pause(); let d = held_one(v[0], v[1]);
            let n = black_box(u32::from(d & 0x0f)); // SIXWIDE
            pause(); assert_eq!(n, 99, "four bits"); return
        }
        #[cfg(debug_assertions)]
        "sixlines" => { let v = black_box([10u8, 200]); pause(); let n = black_box(six_lines(v[0], v[1])); pause(); assert_eq!(n, 99, "four bits"); return }
        "six16" => {
            let v = black_box([10u16, 200]); pause(); let d = held_two(v[0], v[1]); pause();
            let n = black_box(d as u8); // SIX16
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "heldself" => {
            let v = black_box([0u8, 1]); pause(); let d = held_one(v[0], v[1]); pause();
            let n = black_box(d & 0x7f); // HELDSELF
            pause(); assert_eq!(n, 99, "seven bits"); return
        }
        "held16" => {
            let v = black_box([0u16, 1]); pause(); let d = held_two(v[0], v[1]); pause();
            let n = black_box(u32::from(d) & 0x7f); // HELD16
            pause(); assert_eq!(n, 99, "seven bits"); return
        }
        "held32" => {
            let v = black_box([0u32, 1]); pause(); let d = held_four(v[0], v[1]); pause();
            let n = black_box(d & 0x7f); // HELD32
            pause(); assert_eq!(n, 99, "seven bits"); return
        }
        "heldwide" => {
            let v = black_box([0u8, 1]); pause(); let d = held_one(v[0], v[1]); pause();
            let n = black_box(i64::from(d)); pause(); assert_eq!(n, 99, "a byte"); return
        }
        "heldbelow" => {
            let v = black_box([0i8, 1]); pause(); let d = held_below(v[0], v[1]); pause();
            let n = black_box(i64::from(d)); pause(); assert_eq!(n, 99, "a byte below 0"); return
        }
        "heldcut" => {
            let v = black_box([200u32, 100]); pause(); let d = held_sum(v[0], v[1]); pause();
            let n = black_box(d as u8); // HELDCUT
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "fieldlow" => {
            let w = black_box(Written { tag: 1, all: 70_000 }); black_box(w.tag); pause();
            let n = black_box(u32::from(w.low())); // FIELDMAIN
            pause(); assert_eq!(n, 99, "two bytes"); return
        }
        "serialcut" => {
            let v = black_box([30u32, 10]); pause();
            let n = black_box(u32::from(serial(v[0], v[1]).0 as u8)); // SERIALCUT
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "sizecut" => { let v = black_box([200usize, 100]); pause(); let len = black_box((v[0] + v[1]) as u32); pause(); assert_eq!(len as usize, 99, "a length"); return }
        "heldread" => {
            let v = black_box([4669u32, 100]); pause(); let d = black_box(&v)[0]; pause(); // HELDFROM
            let n = black_box(d as u8); // HELDREAD
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "slotof" => {
            let v = black_box([170_000u64, 100_000]); pause();
            let n = black_box(u32::from(slot_of(v[0], v[1]))); // SLOTMAIN
            pause(); assert_eq!(n, 99, "two bytes"); return
        }
        "slotcut" => {
            let v = black_box([170_000u32, 100_000]); pause();
            let n = black_box(u32::from(slot_all(v[0], v[1]) as u16)); // SLOTCUT
            pause(); assert_eq!(n, 99, "two bytes"); return
        }
        "sumlater" => { let v = black_box([200u8, 100]); pause(); let r = sum_in_4(v[0], v[1]); pause(); let n = black_box(low_of_4(r)); pause(); assert_eq!(n, 9999, "the byte"); return }
        "cutlet" => { let v = black_box([200u8, 100]); pause(); let r = sum_in_4(v[0], v[1]); pause(); let n = black_box(byte_by_let(r)); pause(); assert_eq!(n, 9999, "the byte"); return }
        "cutinl" => { let v = black_box([200u8, 100]); pause(); let r = sum_in_4(v[0], v[1]); pause(); let n = black_box(byte_by_from(r)); pause(); assert_eq!(n, 9999, "the byte"); return }
        "cuttwice" => { let v = black_box([200u8, 100]); pause(); let r = sum_in_4(v[0], v[1]); pause(); let n = black_box(byte_twice(r, true)); pause(); assert_eq!(n, 9999, "the byte"); return }
        "cuttup" => { let v = black_box([200u8, 100]); pause(); let r = sum_in_4(v[0], v[1]); pause(); let n = black_box(byte_in_tuple(r)); pause(); assert_eq!(n, 9999, "the byte"); return }
        "cutret" => { let v = black_box([1000u32, 300]); pause(); let r = byte_returned(v[1]); pause(); let n = black_box(u32::from(r)); pause(); assert_eq!(n, 9999, "the byte"); return }
        "widened" => { let v = black_box([0u8, 1]); pause(); let n = black_box(u32::from(less_one(v[0], v[1]))); pause(); assert_eq!(n, 99, "a byte"); return }
        "keepslow" => { let v = black_box([200u32, 100]); pause(); let n = black_box(keeps_low(sum_up(v[0], v[1]))); pause(); assert_eq!(n, 99, "a byte"); return }
        "maincuts" => { let v = black_box([300u16, 200]); pause(); let n = black_box(u32::from(wrap_up(v[0], v[1]) as u8)); pause(); assert_eq!(n, 99, "a byte"); return }
        "down64" | "rest64" | "rest500" | "once64" | "plus64" | "times64" | "or64" | "shift64" => {
            let v = black_box([11u64, 1, u64::from(matches!(mode.as_str(), "once64" | "times64"))]); pause(); let n = black_box(next_64(&v[0], &v[1]));
            let n = black_box(match mode.as_str() {
                "down64" => down_64(n), "rest64" => rest_64(n), "rest500" => rest_500(n), "once64" => once_64(n, &v[2]), "plus64" => plus_64(n, &v[2]), "times64" => times_64(n, &v[2]), "or64" => or_64(n, &v[2]), _ => shift_64(n, &v[2]),
            });
            pause(); assert_eq!(n, 5, "the lower half"); return
        }
        "less64" => { let v = black_box([23u64, 1, 12]); pause(); let n = black_box(next_64(&v[0], &v[1])); let n = black_box(less_64(n, &v[2])); pause(); assert_eq!(n, 5, "the lower half"); return }
        "withup0" | "lessup" | "withup8" | "lessup8" => {
            let (v, up) = (black_box([11u64, 1]), black_box(u32::from(mode.starts_with("lessup")))); pause(); let n = black_box(next_64(&v[0], &v[1]) as u32);
            let mut s = black_box(two_in_64(n, up)); if up == 1 { s = black_box(less_up(s)); }
            let n = if mode.ends_with('8') { black_box(whole_8(s)) as u32 } else { black_box(whole_64(s)) }; pause(); assert_eq!(n, 5, "the first member"); return
        }
        "nextbelow64" => { let (raw, by) = (black_box(-11i64), black_box(1i32)); pause(); let n = black_box(down_below(black_box(next_below(&raw, &by)))); pause(); assert_eq!(n, 5, "the lower half"); return }
        "midbelow" => { let v = black_box([-12i32, -8]); pause(); let n = black_box(mid_below(&v[0], &v[1])); pause(); assert_eq!(n, 5, "the middle"); return }
        "midlater" => { let v = black_box([-12i32, -8]); pause(); let n = mid_below(&v[0], &v[1]); pause(); is_the_middle(n); return }
        "fixed32" | "fixedup" => { let v = black_box([if mode == "fixedup" { 98_304i32 } else { -98_304 }, 131_072]); pause(); let n = black_box(fixed_32(&v[0], &v[1])); pause(); assert_eq!(n, 5, "the product"); return }
        "fixed16" => { let v = black_box([-384i16, 512]); pause(); let n = black_box(fixed_16(&v[0], &v[1])); pause(); assert_eq!(n, 5, "the product"); return }
        "hash16" => { let h = black_box(2_654_435_761u32); pause(); let n = black_box(hash_16(&h)); pause(); assert_eq!(n, 5, "the hash"); return }
        "hash8" => { let h = black_box(2_654_435_761u32); pause(); let n = black_box(hash_8(&h)); pause(); assert_eq!(n, 5, "the hash"); return }
        "halfword" => { let v = black_box([18_446_744_073_709_551_584u64, 12]); pause(); let n = black_box(half_word(&v[0], &v[1])); pause(); assert_eq!(n, 5, "the lower half"); return }
        "byk" => { let v = black_box([-5000i64]); pause(); let n = black_box(by_k(&v[0])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "byten" => { let v = black_box([-120i64]); pause(); let n = black_box(by_ten(&v[0])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "bystored" => { let v = black_box([-7000i64]); let mut m = black_box(1i32); pause(); by_stored(&mut m, &v[0]); pause(); let n = *black_box(&m); assert_eq!(n, 5, "the quotient"); return }
        "byshort" => { let v = black_box([-9000i64]); pause(); let n = black_box(by_short(&v[0])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "bydur" => { let v = black_box([2000i64, 7000]); let mut m = black_box(1i32); pause(); by_dur(&mut m, &v[0], &v[1]); pause(); let n = *black_box(&m); assert_eq!(n, 5, "the quotient"); return }
        "byquarter" => { let v = black_box([-100i64]); pause(); let n = black_box(by_quarter(&v[0])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "byplus1" => { let v = black_box([-100i64]); pause(); let n = black_box(by_plus1(&v[0])); pause(); assert_eq!(n, 5, "the sum"); return }
        "byfive" => { let v = black_box([5000i64]); pause(); let n = black_box(by_k(&v[0])); pause(); assert_eq!(n, 9, "the quotient"); return }
        "bywhole" => { let v = black_box([-4_294_967_301_000i64]); let mut q = black_box(1i64); pause(); by_whole(&mut q, &v[0]); pause(); let n = black_box(*black_box(&q) as i32); pause(); assert_eq!(n, 5, "the quotient"); return }
        "byunsigned" => { let v = black_box([4_294_967_301_000u64]); pause(); let n = black_box(by_unsigned(&v[0])); pause(); assert_eq!(n, 9, "the quotient"); return }
        "fixedwide" => { let v = black_box([-384i16, 512]); pause(); let n = black_box(i32::from(fixed_16(&v[0], &v[1]))); pause(); assert_eq!(n, 5, "the product"); return }
        "byzero" => { let v = black_box([-500i64]); pause(); let n = black_box(by_k(&v[0])); pause(); assert_eq!(n, 9, "the quotient"); return }
        "byrem" => { let v = black_box([-5234i64]); pause(); let n = black_box(by_rem(&v[0])); pause(); assert_eq!(n, 5, "the remainder"); return }
        "udivk" | "udivus" | "udivday" | "udivhour" | "udivten" => {
            let by: u64 = match mode.as_str() { "udivk" => 1000, "udivus" => 1_000_000, "udivday" => 24, "udivhour" => 3_600_000, _ => 10 };
            let v = black_box([4_294_967_301u64 * black_box(by)]); pause();
            let n = black_box(match mode.as_str() { "udivk" => udiv_k(&v[0]), "udivus" => udiv_us(&v[0]), "udivday" => udiv_day(&v[0]), "udivhour" => udiv_hour(&v[0]), _ => udiv_ten(&v[0]) });
            pause(); assert_eq!(n, 9999, "the quotient"); return
        }
        "udiv32" => { let v = black_box([4_294_967u32]); pause(); let n = black_box(udiv_32(&v[0])); pause(); assert_eq!(n, 9999, "the quotient"); return }
        "upre32000" | "upre458752" => {
            let v = black_box([if mode == "upre32000" { 160_007u64 } else { 2_293_767 }]); pause();
            let n = black_box(if mode == "upre32000" { upre_32000(&v[0]) } else { upre_458752(&v[0]) }); pause(); assert_eq!(n, 9999, "the quotient"); return
        }
        "upre1792w" => { let v = black_box([8967u32]); pause(); let n = black_box(upre_1792_w(&v[0])); pause(); assert_eq!(n, 9999, "the quotient"); return }
        "upreown" => { let v = black_box([3_000_000u32]); pause(); let n = black_box(upre_own(&v[0])); pause(); assert_eq!(n, 9999, "the quotient"); return }
        "udivlater" => { let v = black_box([4_294_967_301_000u64, 7]); pause(); let n = black_box(udiv_later(&v[0], &(v[1] as u32))); pause(); assert_eq!(n, 9999, "the sum"); return }
        "udivfield" => { let v = black_box([3u32, 70]); pause(); let n = black_box(udiv_field(UdivPair { a: v[0], b: v[1] })); pause(); assert_eq!(n, 9999, "the quotient"); return }
        "fnv1000" | "adler1000" | "fnvlow" | "fnvint" => {
            let len = if mode == "fnvlow" { 200 } else { 1000 };
            let bytes = black_box((0..len).map(|i| (i * 7 + 3) as u8).collect::<Vec<u8>>()); pause();
            is_the_sum(if mode == "fnvlow" { low_of_hash(&black_box(fnv_of(&bytes))).into() } else if mode == "fnvint" { fnv_by(&bytes, black_box(len)) } else if mode == "fnv1000" { fnv_of(&bytes) } else { adler_of(&bytes) }); return
        }
        "twopanics" => {
            let (bytes, v) = (black_box((0..200).map(|i| (i * 7 + 3) as u8).collect::<Vec<u8>>()), black_box([40u32, 7])); pause();
            let _ = std::panic::catch_unwind(|| is_the_sum(fnv_of(&bytes))); pause();
            is_either(either_of(&v)); return
        }
        "eighths" => {
            let v = black_box([0x2000u32, 185]); pause();
            let mut b = black_box([69u8, 0, 0, 0]); b[2..].copy_from_slice(&((v[0] | v[1]) as u16).to_be_bytes()); pause();
            let n = black_box(eighths(black_box(&b))); pause(); assert_eq!(n, 5, "the offset"); return
        }
        "modek" | "modeki" | "modekfar" | "datekfar" | "flagkfar" | "wrapkfar" => {
            // Each constant is handed over in its register, and not by way of memory.
            let n = match mode.as_str() { "modeki" => mode_ki(black_box(40)), "datekfar" => mode_k(23_040, black_box(375)), "flagkfar" => mode_k(200, black_box(91)), "wrapkfar" => mode_k(65_535, black_box(4465)), _ => mode_k(448, black_box(40)) };
            let n = black_box(n) as u16; let n = black_box(n); if mode != "modek" { pause(); }
            let n = black_box(match mode.as_str() { "datekfar" => year_k(n), "flagkfar" => flag_k(n), _ => owner_k(n) }); pause(); assert_eq!(n, 99, "some bits"); return
        }
        "bytefar" | "octetfar" | "innerfar" => {
            let v = black_box([0x0123_4000u32, 0x567]); pause(); let n = black_box(make_w(v[0], v[1])); pause();
            let n = black_box(match mode.as_str() { "bytefar" => byte_w(n), "octetfar" => octet_w(n), _ => inner_w(n) }); pause(); assert_eq!(n, 99, "some bits"); return
        }
        "signgiven" => { let n = black_box(mode_k(200, black_box(37))); pause(); let n = black_box(sign_wide(n as i8)); pause(); assert_eq!(n, 99, "some bits"); return } // SIGNGIVEN
        "signback" => { let n = black_box(mode_k(200, black_box(37))); pause(); let n = black_box(back_k(n)); pause(); assert_eq!(n, 99, "some bits"); return }
        "c_minus0" | "c_minus2" | "c_minusover0" | "c_minusover2" => {
            let b = black_box(206u8); pause();
            let n = black_box(unsafe { match mode.as_str() { "c_minus0" => c_minus0(&b), "c_minus2" => c_minus2(&b), "c_minusover0" => c_minusover0(&b), _ => c_minusover2(&b) } }); pause(); assert_eq!(n, 99, "some bits"); return
        }
        "c_signed0" | "c_signed2" => {
            let v = black_box([200, 37]); pause(); let n = sum_32(v[0], v[1]);
            let n = black_box(unsafe { if mode == "c_signed0" { c_signed0(n) } else { c_signed2(n) } }); pause(); assert_eq!(n, 99, "some bits"); return
        }
        "signkfar" => { let n = black_box(mode_k(200, black_box(37))); pause(); let n = black_box(sign_k(n)); pause(); assert_eq!(n, 99, "some bits"); return }
        "wraps8" => { let v = black_box([200u8, 100]); pause(); let n = black_box(u32::from(wraps_8(v[0], v[1]))); pause(); assert_eq!(n, 99, "a byte"); return }
        "wraps16" => { let v = black_box([300u16, 700]); pause(); let n = black_box(u32::from(wraps_16(v[0], v[1]))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "check8" => { let v = black_box([200u8, 100, 50]); pause(); let n = black_box(u32::from(check_8(&v))); pause(); assert_eq!(n, 99, "a byte"); return }
        "under16" => { let v = black_box([10u16, 40_000]); pause(); let n = black_box(u32::from(under_16(v[0], v[1]))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "under16more" => { let v = black_box([10u16, 40_000]); pause(); let n = black_box(u32::from(under_16_more(v[0], v[1]))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "below16more" => { let v = black_box([-50i16, 10]); pause(); let n = black_box(i32::from(below_16_more(v[0], v[1]))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "putk" => {
            let (n, mut to) = (black_box(70_456u32), black_box(0u16)); pause(); let n = black_box(put_k(&mut to, n)); pause();
            let n = black_box(n as u16); // PUTCUT
            pause(); assert_eq!(n, 99, "two bytes beside {}", black_box(to)); return
        }
        "lower16" => { let n = black_box(70_000u32); pause(); let n = black_box(u32::from(lower_16(n))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "bywide" => {
            let (n, w) = (black_box(70_000u32), black_box(3u16)); pause(); let n = black_box(by_wide(n, &w)); pause();
            let n = black_box(n as u16); // WIDECUT
            pause(); assert_eq!(n, 99, "two bytes"); return
        }
        "nextcut" => {
            let n = black_box(70_000u32); pause();
            let n = black_box(next_16(n) as u8); // NEXTCUT
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "castsum" => { let v = black_box([30_000u32, 40_000]); pause(); let n = black_box(u32::from(cast_sum(v[0], v[1]))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "below64" => { let v = black_box([3u64, 10]); pause(); let n = black_box(low_half(below_64(v[0], v[1]))); pause(); assert_eq!(n, 99, "4 bytes"); return }
        "belowi64" => { let v = black_box([5i64, 10, 2]); pause(); let n = black_box(low_half(below_i64(&v) as u64)); pause(); assert_eq!(n, 99, "4 bytes"); return }
        "ones8" | "ones8read" | "ones16" => {
            let v = black_box([10i32, 45]); let mut r = black_box(Kept { kind: 1, half: 2 }); pause();
            if mode == "ones16" { ones_16(&mut r, v[0], v[1]) } else { ones_8(&mut r, v[0], v[1]) }
            if mode == "ones8read" { pause() }
            let r = black_box(&r); let n = black_box(if mode == "ones16" { u32::from(r.half) } else { u32::from(r.kind) }); pause(); assert_eq!(n, 99, "a part"); return
        }
        "dec8" => { let v = black_box([0u8, 1]); pause(); let n = black_box(u32::from(dec_8(v[0], v[1]))); pause(); assert_eq!(n, 99, "a byte"); return }
        "negsum" => { let v = black_box([-50i16, 10, 5]); pause(); let n = black_box(i32::from(neg_sum(&v))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "big8" => { let n = black_box(5u8); pause(); let n = black_box(u32::from(big_8(n))); pause(); assert_eq!(n, 99, "a byte"); return }
        "xor16" => {
            let v = black_box([308u16, 513]); pause();
            let n = black_box(u32::from(xor_16(v[0], v[1]))); // XORCALL
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "xorlow" => { let v = black_box([308u32, 513]); pause(); let n = black_box(low_of(xor_all(v[0], v[1]))); pause(); assert_eq!(n, 99, "a byte"); return }
        "or16" => {
            let v = black_box([308u16, 513]); pause();
            let n = black_box(u32::from(or_16(v[0], v[1]))); // ORCALL
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "longshift" => { let n = black_box(2_097_152u64); pause(); let n = black_box(long_shift(&n)); pause(); assert_eq!(n, 99, "4 bytes"); return }
        "lowboth" => { let v = black_box([4660u32, 9]); pause(); let n = black_box(u32::from(low_both(v[0], v[1]))); pause(); assert_eq!(n, 99, "a byte"); return }
        "shiftplus" => {
            let n = black_box(0xff81_0000u32); pause();
            let n = black_box(shift_plus(n) as u8); // SHIFTCUT
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "cutbelow" => {
            let v = black_box([100i32, 400]); pause(); let n = black_box(less_32(v[0], v[1])); pause();
            let n = black_box(n as u8); // CUTBELOW
            pause(); assert_eq!(n, 99, "a byte"); return
        }
        "below16" => { let v = black_box([-50i16, 10]); pause(); let n = black_box(i32::from(below_16(v[0], v[1]))); pause(); assert_eq!(n, 99, "two bytes"); return }
        "third2" => {
            let v = black_box([23u8, 2, 3]); pause(); let v = black_box(third_2(Three { a: v[0], b: v[1], c: v[2] })); pause();
            let n = black_box(third_of(v)); pause(); assert_eq!(n, 99, "a byte of {} and {}", v.a, v.b); return
        }
        "lowandwide" => { let (a, b) = (black_box(4660u32), black_box(9u8)); pause(); let n = black_box(u32::from(low_and(a, b))); pause(); assert_eq!(n, 99, "a byte"); return }
        "lowand" => { let (a, b) = (black_box(4660u32), black_box(9u8)); pause(); let n = black_box(low_and(a, b)); pause(); assert_eq!(n, 99, "a byte"); return }
        #[cfg(debug_assertions)]
        "handed" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.slot()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "handedsum" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.slot_sum()), 70005, "the low part"); return }
        #[cfg(debug_assertions)]
        "handfirst" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.first()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "handmember" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.member()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "handfloat" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.count()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "handpair" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.short()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "handown" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.own_cut()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "handhalf" => { let l = ledger(&[number_in("30000"), number_in("40000")]); assert_eq!(u32::from(l.lower_half()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "handedlate" => { let l = ledger(&[number_in("30000"), number_in("40000")]); pause(); assert_eq!(u32::from(l.slot()), 70000, "the low part"); return }
        #[cfg(debug_assertions)]
        "rednow" => { let c = Dye::new(number_in("10"), number_in("20"), number_in("200")); let r = black_box(&c).red(); assert_eq!(black_box(r), 9, "the red"); return }
        #[cfg(debug_assertions)]
        "bluenow" => { let c = Dye::new(number_in("10"), number_in("20"), number_in("200")); let b = black_box(&c).blue(); assert_eq!(black_box(b), 200, "the blue"); return }
        #[cfg(debug_assertions)]
        "pixelred" | "pixelgreen" | "ringslot" => {
            let path = std::env::temp_dir().join(format!("cuts-pixel-{}", std::process::id()));
            std::fs::write(&path, [10u8, 20, 200]).unwrap();
            let bytes = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let c = Pixel::new(&bytes);
            match mode.as_str() {
                "pixelred" => assert_eq!(c.red(), 9, "the red"),
                "pixelgreen" => assert_eq!(c.green(), 21, "the green"),
                _ => assert_eq!(ring_slot(u32::from(bytes[1])), 21, "the slot"),
            }
            return
        }
        #[cfg(debug_assertions)]
        "redlater" => { let c = Dye::new(number_in("10"), number_in("20"), number_in("200")); pause(); let r = black_box(&c).red(); pause(); assert_eq!(black_box(r), 9, "the red"); return }
        #[cfg(debug_assertions)]
        "bluelater" => { let c = Dye::new(number_in("10"), number_in("20"), number_in("200")); pause(); let b = black_box(&c).blue(); pause(); assert_eq!(black_box(b), 200, "the blue"); return }
        #[cfg(debug_assertions)]
        "patchof" => { let v = Version { major: black_box(1), minor: black_box(2), patch: number_in("3") }; pause(); let n = black_box(patch_of(black_box(v))); pause(); assert_eq!(n, 99, "the patch"); return }
        #[cfg(debug_assertions)]
        "belowfield" => { let n = shifted(black_box(7)); pause(); assert_eq!(n, 5, "the shifted"); return }
        #[cfg(debug_assertions)]
        "quarterbelow" => { let n: i16 = black_box("-300").parse().unwrap(); let q = black_box(quartered(black_box(&n))); pause(); assert_eq!(q, 5, "the quarter"); return }
        #[cfg(debug_assertions)]
        "huebyte" => {
            let [red, green, blue] = ["10", "20", "200"].map(|n| black_box(n).parse::<u32>().unwrap());
            let c = Hue::of_bytes(red as u8, green as u8, blue as u8);
            assert_eq!(black_box(&c).blue(), 5, "the member"); return
        }
        #[cfg(debug_assertions)]
        "huebytewhole" => {
            // Not by `map`, which stores the numbers through a pointer: each is then followed as a copy.
            let red = black_box("10").parse::<u32>().unwrap() as u8;
            let green = black_box("20").parse::<u32>().unwrap() as u8;
            let blue = black_box("200").parse::<u32>().unwrap() as u8;
            let c = Hue::of_bytes(red, green, blue);
            assert_eq!(hue_green(black_box(&c).0), 5, "the member"); return
        }
        #[cfg(debug_assertions)]
        "huelow" | "hueblue" | "huered" | "huegreen" | "huelow2" | "hueblue2" | "huered2" | "huegreen2" => {
            let c = Hue::new(number_in("10"), number_in("20"), number_in("200"));
            if mode.ends_with('2') { pause(); }
            let c = black_box(&c);
            let n = match mode.trim_end_matches('2') { "huelow" => c.low(), "hueblue" => c.blue(), "huered" => c.red(), _ => hue_green(c.0) };
            assert_eq!(n, 5, "the member"); return
        }
        #[cfg(debug_assertions)]
        "ononeline" => { let v = black_box([70000u32, 5]); pause(); let n = on_one_line(&v); assert_eq!(n, 5, "the byte"); return }
        "argcount" => { let n = of_arguments(std::env::args().count() as u8 + 6); assert_eq!(n, 80, "the count"); return }
        "topped" => { let n = topped(number_in("200"), number_in("100")); assert_eq!(n, 44, "the sum"); return }
        "topped16" => { let n = topped16(number_in("60000"), number_in("10000")); assert_eq!(n, 4464, "the sum"); return }
        "topped32" => { let n = topped32(number_in("4000000000"), number_in("1000000000")); assert_eq!(n, 705032704, "the sum"); return }
        "fullest" => { let n = fullest(number_in("200")); assert_eq!(n, 200, "the level"); return }
        "seats" => { let guests = second_argument(); pause(); assert_eq!(seats(black_box("12"), black_box(&guests)), 36, "the seats"); return }
        "fee" => { let late = second_argument(); pause(); assert_eq!(fee(black_box("12"), black_box(&late)), 12, "the fee"); return }
        "oneword" => { let w = in_one_word(); black_box((w.id, w.flags, w.level)); assert_eq!(w.kind, 4, "the kind"); return }
        #[cfg(debug_assertions)]
        "litgrade" => { let n = grade(black_box(90)); pause(); assert_eq!(n, 'A', "the grade"); return }
        #[cfg(debug_assertions)]
        "litzeros" => { let n = transposed(black_box(&[[1, 2, 3], [4, 5, 6], [7, 8, 10]])); pause(); assert_eq!(n[1][1], 5, "the corner"); return }
        #[cfg(debug_assertions)]
        "litprices" => { dearest(); return }
        #[cfg(debug_assertions)]
        "litstay" => { let bookings = vec![Booking { room: 1, nights: 3 }]; let n = stay(&bookings); pause(); assert_eq!(n, 255, "the price of the stay"); return }
        #[cfg(debug_assertions)]
        "litstayread" => { let n = stay_read("1", "3"); pause(); assert_eq!(n, 255, "the price of the stay"); return }
        "textonly" => { assert_eq!(text_only(black_box("12")), 36, "the number"); return }
        "c_meter0" => { let n = unsafe { c_meter0(black_box(b"123456 135790\0").as_ptr().cast()) }; assert_eq!(n, 12334, "the difference"); return }
        "c_meter2" => { let n = unsafe { c_meter2(black_box(b"123456 135790\0").as_ptr().cast()) }; assert_eq!(n, 12334, "the difference"); return }
        _ => panic!("no such mode: {}", mode),
    };
    let row = black_box(row);
    pause();
    assert_eq!(row.n, 5, "the number of row {}", row.id);
}
