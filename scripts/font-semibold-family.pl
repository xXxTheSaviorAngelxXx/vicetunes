#!/usr/bin/perl
# Slint embeds one font per family, so Inter SemiBold (typographic family "Inter") would be dropped in
# favour of Inter Regular. This rewrites the `name` table of Inter-SemiBold.ttf without the typographic
# name records (IDs 16, 17, 21, 22), so its family is the legacy "Inter SemiBold". Nothing else changes.
# Inter declares no Reserved Font Name (assets/fonts/OFL-Inter.txt), so this is allowed by the OFL.
# usage: perl font-semibold-family.pl <original Inter-SemiBold.ttf> <output.ttf>
use strict; use warnings;
my ($in, $out) = @ARGV;
open my $fh, '<:raw', $in or die; local $/; my $d = <$fh>; close $fh;
my $n = unpack('n', substr($d, 4, 2));
my ($dir, $off, $len);
for my $i (0 .. $n - 1) {
    my $p = 12 + 16 * $i;
    if (substr($d, $p, 4) eq 'name') { $dir = $p; ($off, $len) = unpack('NN', substr($d, $p + 8, 8)); }
}
die 'no name table' unless defined $dir;
my $t = substr($d, $off, $len);
my ($fmt, $count, $so) = unpack('nnn', $t);
die 'format 0 only' unless $fmt == 0;
my ($recs, $strings) = ('', '');
my $kept = 0;
for my $i (0 .. $count - 1) {
    my ($pl, $en, $la, $id, $l, $o) = unpack('nnnnnn', substr($t, 6 + 12 * $i, 12));
    next if $id == 16 || $id == 17 || $id == 21 || $id == 22;
    $recs .= pack('nnnnnn', $pl, $en, $la, $id, $l, length($strings));
    $strings .= substr($t, $so + $o, $l);
    $kept++;
}
my $new = pack('nnn', 0, $kept, 6 + 12 * $kept) . $recs . $strings;
$new .= "\0" while length($new) % 4;
my $newoff = length($d);
$d .= "\0" while length($d) % 4;
$newoff = length($d);
$d .= $new;
substr($d, $dir + 8, 8) = pack('NN', $newoff, length($new));
# table checksum
my $sum = 0; $sum = ($sum + $_) & 0xFFFFFFFF for unpack('N*', $new);
substr($d, $dir + 4, 4) = pack('N', $sum);
open my $oh, '>:raw', $out or die; print $oh $d; close $oh;
print "wrote $out ($kept name records)\n";
