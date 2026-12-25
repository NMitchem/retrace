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
//   cuts written  the first member of `pack` as text
//   cuts byte     the last byte (BYTE) of a product of four bytes (TIMES)
//   cuts signed   the lower half of 8589934585, which is -7, with its sign in 8 bytes (SIGNED)
//   cuts bumped   the first of two numbers in one word, of which the word was counted up (BUMP) before it was taken out (FIRST)
//   cuts upper    8, a product (TIMES) without its last byte (UPPER)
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
//   cuts lastone  168, the last byte of the 1192 that was expected, of which `all as u8` hands all back and the caller leaves out the rest (LASTCALL)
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
//   cuts addten   74 of a member of 1027 that is counted up by 7 times 10 in its word (ADDTEN)
//   cuts addthree 25, the same by 7 times 3 (ADDTHREE)
//   cuts darker   240 of 250 (DARKER), the first of four bytes in a register of which the others are 255; less300  -50 of it, as an `i32` (LESS300)
//   cuts flaggedk  as flagged, of two constants: nothing says there that the compiler did not calculate with several members in a word
//   cuts c_triple0  900, three times a 300 (CTRIPLE) in a member of 12 bits (CID); c_triple2 the same in optimised C
//   cuts down64   12, a `u32` of the 12 that a sum of two `u64` made (NEXT64) and a calculation after it left as it was: less its remainder by 4 (DOWN64), its remainder by 1000 (REST64,
//                 rest64) and the remainder of that by 500 (REST500, rest500), the same of -12 in an `i64` (NEXTBELOW, DOWNBELOW, below64); and by a number of the program's: divided by 1 (once64), with 0 added (plus64), times 1 (times64),
//                 an `or` with 0 (or64), and a shift by 0 (shift64)
//   cuts less64   12, the remainder by 1000 of the 24 of a sum less the program's own 12 (LESS64)
//   cuts withup0  12, the first member of a struct of 8 bytes that has a 0 above it (TWOIN64): the whole of it is taken as one number, whose remainder by 1000 goes on (WHOLE64)
//   cuts lessup   the same, where the member above was a 1 and was counted down before (LESSUP)
//   cuts withup8, lessup8  the two with a remainder of 8 bytes (WHOLE8), of which 4 are taken later
//   cuts eighths  1480, eight times the lowest 13 bits (EIGHTHS) of two bytes in network order: the offset of a fragment in an IPv4 header
//   cuts rounded  33, of 16 that is 16 once more on its way (ROUND1 to ROUND4)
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
//   cuts brighter 42, twice a 21 (BRIGHTER), which goes into a word below two zeros (RGBWORD): the three come in one register
//   cuts nexthost 22, one more than a 21 (HOSTADD), as the last of four bytes, the others of which are 0 (HOSTWORD)
//   cuts topwords 5, which a line made of 17 and 4 (WORDS4), and which is taken out of a word that another number had no bits in the place of (TOPWORDS)
//   cuts quadwords 20, four times (QUADWORDS) that 5, where it is the upper half of a byte
//   cuts netprice 140, 7 less than three times 49 (FULLPRICE), by the same sum in two branches (NETLONG, NETSHORT)
//   cuts halfif   50, one more than 49 (HALFIF1), and half of it where that is over 100 (HALFIF2)
//   cuts wirelast 149, the lowest byte (WIRELAST) of 210000021 (PRODUCT4), which lies in the network's order
//   cuts wirehigh 3204, the upper half (WIREHIGH) of that
//   cuts wirelow  22677, its lower half, which `as` leaves (WIRELOW)
//   cuts readtwice 4485 of two bytes that were stored one by one and are read one by one, with the first stored once more after that (PUTOTHER), the same byte; readtaken, 200 that way, where
//                 `mem::take` leaves a 0 (TAKEHIGH); pieces13, 70300 that comes through a socket in 1 and 3 bytes into a zeroed buffer (ZEROED), and pieces1111, in four times one
//   cuts wire13   6293, the lowest 13 bits of that (WIRE13), and wire11 149, the lowest 11 (WIRE11); flagged 4485, the lowest 13 of 20869 (FLAGGED, WITHOUTFLAGS), which was not turned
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
//   cuts wrapped8 205, of -51 (WRAPPED8)
//   cuts turn2    167, of 5 and 7 that come by one load (TURN2)
//   cuts turn17   585105410, of 70000 that is turned by hand (TURN17)
//   cuts turn33   the same of a number of 8 bytes (TURN33)
//   cuts mixed3   645, of 5, 60 and 700 by an exclusive or (MIXED3), which are members of 4, 8 and 20 bits of one word (PACKED20)
//   cuts apart2   88, of 300 and 212 in a constant array (APART2)
//   cuts apart4   the same of 400, 100 and 212 in 4 bytes each (APART4)
//   cuts lowest   201, the low byte (LOWEST) of a sum (AGAIN), where the number that the sum is one more than has the same upper byte
//   cuts lowest2  the same of a sum that is not checked (AGAIN2)
//   cuts byteof   -56, the low byte of a sum (BYTEOF) of 300 and 156, which come from text
use std::hint::black_box;

#[repr(C)] #[derive(Clone, Copy)] struct Sum { all: u64, other: u64 }
#[derive(Clone, Copy)] struct Row { id: u64, n: u64 }
#[repr(C)] #[derive(Clone, Copy)] struct Parts { a: u16, b: u16, c: u32 }
#[repr(C)] #[derive(Clone, Copy)] struct Pair { lo: u32, hi: u32 }
#[repr(C)] #[derive(Clone, Copy)] struct Bytes { before: u8, n: u8, after: u8, last: u8 }

fn pause() { println!("."); } // a system call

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
#[inline(never)] fn times(a: u32, b: u32) -> u32 { a.wrapping_mul(b) } // TIMES
#[inline(never)] fn byte(r: &mut Bytes, n: u32) { r.n = n as u8; } // BYTE
#[inline(never)] fn signed(s: &Sum) -> Row { Row { id: 1, n: s.all as i32 as u64 } } // SIGNED
#[inline(never)] extern "C" fn bump(key: u64) -> u64 { key + 1 } // BUMP
#[inline(never)] fn first(key: u64) -> u32 { key as u32 } // FIRST
#[inline(never)] fn upper(n: &u32) -> u32 { *n >> 8 } // UPPER
#[inline(never)] fn top(n: &u32) -> u16 { (*n >> 16) as u16 } // TOP
#[inline(never)] extern "C" fn second(p: Pair) -> u32 { p.hi } // SECOND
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
#[inline(never)] fn product4(v: &[u32; 2]) -> u32 { v[0] * 3 + v[1] } // PRODUCT4
#[inline(never)] fn wire_last(n: &u32) -> u32 { u32::from_be(*n) & 0xff } // WIRELAST
#[inline(never)] fn wire_high(n: &u32) -> u16 { (u32::from_be(*n) >> 16) as u16 } // WIREHIGH
#[inline(never)] fn wire_low(n: &u32) -> u16 { u32::from_be(*n) as u16 } // WIRELOW
#[inline(never)] fn wire_13(n: &u32) -> u16 { u32::from_be(*n) as u16 & 0x1fff } // WIRE13
#[inline(never)] fn wire_11(n: &u32) -> u16 { u32::from_be(*n) as u16 & 0x7ff } // WIRE11
#[inline(never)] fn flagged(v: &[u16; 2]) -> u16 { v[0].wrapping_add(v[1]) } // FLAGGED
#[inline(never)] fn without_flags(n: &u16) -> u16 { *n & 0x1fff } // WITHOUTFLAGS
#[inline(never)] fn pages2(n: u32) -> u32 {
    let a = n + 255; // PAGES1
    a & !255 // PAGES2
}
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

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let mut s = black_box(Sum { all: 0, other: 7 });
    let (a, b) = match mode.as_str() { "short" | "parts" => (70001, 3), "masked" | "keep8" | "loaded" => (700, 3), "pack" | "packhi" | "over" | "written" | "cast" => (4295041861, 3), "signed" => (8589934585, 1), _ => (1037, 4) };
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
        "over" => { let p = black_box(over(made(&a, &b))); pause(); assert_eq!(p as u16, 6, "the lowest"); return }
        "keep8" => { let mut r = black_box(Bytes { before: 1, n: 0, after: 2, last: 3 }); keep8(&mut r, made(&a, &b)); pause(); assert_eq!(black_box(r).n, 5, "the byte"); return }
        "sum8" => { let mut r = black_box(Bytes { before: 1, n: 0, after: 2, last: 3 }); let of = black_box([200u8, 100]); pause(); sum8(&mut r, &of[0], &of[1]); pause(); assert_eq!(black_box(r).n, 5, "the byte"); return }
        "divu" => { let of = black_box([3000000000u32, 7]); pause(); let n = black_box(divu(&of[0], &of[1])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "divi" => { let of = black_box([-1294967296i32, -7]); pause(); let n = black_box(divi(&of[0], &of[1])); pause(); assert_eq!(n, 5, "the quotient"); return }
        "sum" => { let of = black_box([-1294967296i32, 2000000000]); pause(); let n = black_box(sum(&of[0], &of[1])); pause(); assert_eq!(n, 5, "the sum"); return }
        "turned" => { let of = black_box([0u8, 0, 1, 44]); pause(); let n = black_box(turned(&of)); pause(); assert_eq!(n, 5, "the number"); return }
        "next" => { let of = black_box([0u8, 0, 1, 44]); pause(); let n = black_box(next(&of)); pause(); assert_eq!(n, 5, "the next"); return }
        "loaded" => { let n = black_box(made(&a, &b)); pause(); let n = black_box(loaded(black_box(&n))); pause(); assert_eq!(n, 5, "the byte"); return } // READ
        "written" => { let text = pack(made(&a, &b), black_box(6)).lo.to_string(); pause(); assert_eq!(text, "x", "the first"); return }
        "byte" => { let of = black_box([700u32, 3]); let mut r = black_box(Bytes { before: 1, n: 0, after: 2, last: 3 }); pause(); byte(&mut r, times(of[0], of[1])); pause(); assert_eq!(black_box(r).n, 5, "the byte"); return }
        "signed" => signed(&s),
        "bumped" => { let key = black_box(black_box(3u64) << 32 | black_box(4)); pause(); let n = black_box(first(bump(key))); pause(); assert_eq!(n, 99, "the first"); return }
        "upper" => { let of = black_box([700u32, 3]); let n = black_box(times(of[0], of[1])); pause(); let n = black_box(upper(black_box(&n))); pause(); assert_eq!(n, 5, "without the byte"); return }
        "top" => { let of = black_box([70001u32, 700]); let n = black_box(times(of[0], of[1])); pause(); let n = black_box(top(black_box(&n))); pause(); assert_eq!(n, 5, "the upper half"); return }
        "second" => { let n = black_box(second(both(&black_box(5), &black_box(6)))); pause(); assert_eq!(n, 9, "the second"); return }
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
        "lastone" => { let all = black_box(1192u64); pause(); check(lastone(*black_box(&all)).into(), 1192); return } // LASTCALL
        "rot" => { let t = black_box([rot(black_box(b'L'), black_box(3)), rot(black_box(b'M'), black_box(3))]); pause(); assert_eq!(String::from_utf8(t.to_vec()).unwrap(), "NO", "the letters"); return }
        "mix" => { let t = black_box(mix(black_box(b"Hi"), black_box(b"aB"))); pause(); assert_eq!(String::from_utf8(t.to_vec()).unwrap(), "NO", "the letters"); return }
        "disc" => { let n = black_box(disc(black_box(250))); pause(); assert_eq!(n, 5, "the price"); return }
        "later" => { let n = black_box(later(205)); pause(); assert_eq!(n, 5, "the byte"); return }
        "eighth8" => { let n = black_box(eighth8(205)); pause(); assert_eq!(n, 5, "the byte"); return }
        "rounded" => { let v = black_box(16u32); pause(); let n = black_box(rounded(&v)); pause(); assert_eq!(n, 5, "the round"); return }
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
        "masked3" => { let v = black_box(300u32); pause(); let n = black_box(masked3(&v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "narrow3" => { let v = black_box(300u32); pause(); let n = black_box(narrow3(v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "narrow64" => { let v = black_box(4_294_967_299u64); pause(); let n = black_box(narrow64(v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "longer" => { let v = black_box([-60i32, 4]); pause(); let n = black_box(longer(&v)); pause(); assert_eq!(n, 5, "the sum"); return }
        "sumup8" | "sumcut8" => { let v = black_box([if mode == "sumup8" { 3u32 } else { 6 }, 5]); pause(); let n = black_box(sumup8(&v)); pause(); assert_eq!(n, 20, "the place"); return }
        "sumup8c" => { let n = black_box(sumup8(black_box(&[3, 5]))); pause(); assert_eq!(n, 20, "the place"); return }
        "next8" => { let v = black_box([200u8, 7, 100]); pause(); let n = black_box(next8(pack8(v[0], v[1], v[2]))); pause(); assert_eq!(n, 5, "the green"); return }
        "even3" => { let v = black_box(13u32); pause(); let n = black_box(even3(&v)); pause(); assert_eq!(n, 5, "the even one"); return }
        "port2" | "port1" => {
            let (v, mut p) = (black_box([70_000u32, 21]), black_box(Peer { family: 2, port: 7 })); pause();
            to_wire(&mut p, if mode == "port2" { port2(&v) } else { port1(&v) });
            let n = black_box(from_wire(black_box(&p))); pause(); assert_eq!(n, 5, "the port of family {}", p.family); return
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
        "smallb" | "smallref" | "smallneg" => {
            let v = black_box(if mode == "smallneg" { [-20i32, -4] } else { [300, 156] }); pause(); let s = black_box(small(&v));
            let n = black_box(if mode != "smallref" { small_b(s) } else { small_ref(black_box(&s)) }); pause(); assert_eq!(n, 5, "the second of {} and {}", s.a, s.c); return
        }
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
        "below64" => { let (raw, by) = (black_box(-11i64), black_box(1i32)); pause(); let n = black_box(down_below(black_box(next_below(&raw, &by)))); pause(); assert_eq!(n, 5, "the lower half"); return }
        "eighths" => {
            let v = black_box([0x2000u32, 185]); pause();
            let mut b = black_box([69u8, 0, 0, 0]); b[2..].copy_from_slice(&((v[0] | v[1]) as u16).to_be_bytes()); pause();
            let n = black_box(eighths(black_box(&b))); pause(); assert_eq!(n, 5, "the offset"); return
        }
        _ => panic!("no such mode: {}", mode),
    };
    let row = black_box(row);
    pause();
    assert_eq!(row.n, 5, "the number of row {}", row.id);
}
