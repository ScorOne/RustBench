param([Parameter(Mandatory)][string]$Path)

$ErrorActionPreference = 'Stop'
$image = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Path).Path)
function U16([int]$offset) { [BitConverter]::ToUInt16($image, $offset) }
function U32([int]$offset) { [BitConverter]::ToUInt32($image, $offset) }

$pe = U32 0x3c
if ((U16 0) -ne 0x5a4d -or (U32 $pe) -ne 0x4550 -or (U16 ($pe+4)) -ne 0x8664) {
    throw 'Expected an x86-64 PE executable.'
}
$optional = $pe + 24
if ((U16 $optional) -ne 0x20b -or (U16 ($pe+20)) -lt 224) {
    throw 'Expected a PE32+ optional header with data directories.'
}
$sections = $optional + (U16 ($pe+20))
function FileOffset([uint32]$rva) {
    for ($i = 0; $i -lt (U16 ($pe+6)); $i++) {
        $section = $sections + $i * 40
        $start = U32 ($section+12)
        $length = U32 ($section+16)
        if ($rva -ge $start -and ([long]$rva - $start) -lt $length) {
            $offset = [long](U32 ($section+20)) + $rva - $start
            if ($offset -ge 0 -and $offset -lt $image.Length) { return [int]$offset }
        }
    }
    throw "RVA outside file-backed PE sections: $rva"
}

$imports = foreach ($table in @(
    @{ Index = 1; Size = 20; Name = 12 },
    @{ Index = 13; Size = 32; Name = 4 }
)) {
    if ((U32 ($optional+108)) -le $table.Index) { continue }
    $directory = $optional + 112 + 8*$table.Index
    $rva = U32 $directory
    $size = U32 ($directory+4)
    if ($rva -eq 0 -and $size -eq 0) { continue }
    $terminated = $false
    for ($offset = 0; ($offset + $table.Size) -le $size; $offset += $table.Size) {
        $entry = FileOffset ($rva + $offset)
        $nameRva = U32 ($entry+$table.Name)
        if ($nameRva -eq 0) { $terminated = $true; break }
        if ($table.Index -eq 13 -and (U32 $entry) -ne 1) {
            throw 'Unsupported non-RVA delay-import descriptor.'
        }
        $nameOffset = FileOffset $nameRva
        $end = [Array]::IndexOf($image, [byte]0, $nameOffset)
        if ($end -lt 0 -or $end - $nameOffset -gt 255) { throw 'Malformed import name.' }
        [Text.Encoding]::ASCII.GetString($image, $nameOffset, $end - $nameOffset).ToLowerInvariant()
    }
    if (!$terminated) { throw 'Missing PE import table terminator.' }
}
if (!$imports) { throw 'No PE imports found.' }
$imports | Sort-Object -Unique
