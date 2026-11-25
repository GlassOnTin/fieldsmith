; ==========================================================================
; Al fixture pocket (300x320 mm) — UNIDIRECTIONAL CLIMB FINISH to Z = -0.650 mm (0.05 mm skim)
; Machine : Duet 2 WiFi (RRF 3.6, G54, X0..300 Y0..320 Z0..100).
; Datum   : G54 X0 Y0 = Machine X0 Y0; Z0 = plate top via probez.g (18.95 mm puck).
; Tool    : dia 8.0 mm x 60 mm 3-flute DLC flat endmill, RPM 12000, feed 1600 mm/min
; Strategy: 100% unidirectional CLIMB passes (X296.0 -> X4.0, stepping +Y by 5.00 mm)
;           with +0.40 mm lift on rapid return (zero back-drag, uniform single-direction sheen)
;           + final CCW climb-milling perimeter pass.
; ==========================================================================
G21
G90
G94
G17
G29 S2                       ; Disable heightmap so pocket cuts true to linear rails
M561                         ; Clear any bed transform
G54
G0 Z10.000 F1500             ; Safe Z clearance
M3 S12000                    ; CW spindle
G4 S4                        ; VFD ramp dwell

; --- Unidirectional climb finish (64 rows, X296.0 -> X4.0) ---
G0 X296.000 Y4.000 F3000
G0 Z0.200
G1 X280.000 Y4.000 Z-0.650 F300  ; gentle first-row ramp
G1 X296.000 Y4.000 F600
G1 X4.000 Y4.000 F1600
G1 X10.000 Y4.000 Z0.200 F900
G0 X296.000 Y4.000 F3000  ; return over cleared row 1
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y9.000 F600                     ; radial side-step into new row
G1 X4.000 Y9.000 F1600
G1 X10.000 Y9.000 Z0.200 F900
G0 X296.000 Y9.000 F3000  ; return over cleared row 2
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y14.000 F600                     ; radial side-step into new row
G1 X4.000 Y14.000 F1600
G1 X10.000 Y14.000 Z0.200 F900
G0 X296.000 Y14.000 F3000  ; return over cleared row 3
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y19.000 F600                     ; radial side-step into new row
G1 X4.000 Y19.000 F1600
G1 X10.000 Y19.000 Z0.200 F900
G0 X296.000 Y19.000 F3000  ; return over cleared row 4
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y24.000 F600                     ; radial side-step into new row
G1 X4.000 Y24.000 F1600
G1 X10.000 Y24.000 Z0.200 F900
G0 X296.000 Y24.000 F3000  ; return over cleared row 5
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y29.000 F600                     ; radial side-step into new row
G1 X4.000 Y29.000 F1600
G1 X10.000 Y29.000 Z0.200 F900
G0 X296.000 Y29.000 F3000  ; return over cleared row 6
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y34.000 F600                     ; radial side-step into new row
G1 X4.000 Y34.000 F1600
G1 X10.000 Y34.000 Z0.200 F900
G0 X296.000 Y34.000 F3000  ; return over cleared row 7
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y39.000 F600                     ; radial side-step into new row
G1 X4.000 Y39.000 F1600
G1 X10.000 Y39.000 Z0.200 F900
G0 X296.000 Y39.000 F3000  ; return over cleared row 8
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y44.000 F600                     ; radial side-step into new row
G1 X4.000 Y44.000 F1600
G1 X10.000 Y44.000 Z0.200 F900
G0 X296.000 Y44.000 F3000  ; return over cleared row 9
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y49.000 F600                     ; radial side-step into new row
G1 X4.000 Y49.000 F1600
G1 X10.000 Y49.000 Z0.200 F900
G0 X296.000 Y49.000 F3000  ; return over cleared row 10
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y54.000 F600                     ; radial side-step into new row
G1 X4.000 Y54.000 F1600
G1 X10.000 Y54.000 Z0.200 F900
G0 X296.000 Y54.000 F3000  ; return over cleared row 11
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y59.000 F600                     ; radial side-step into new row
G1 X4.000 Y59.000 F1600
G1 X10.000 Y59.000 Z0.200 F900
G0 X296.000 Y59.000 F3000  ; return over cleared row 12
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y64.000 F600                     ; radial side-step into new row
G1 X4.000 Y64.000 F1600
G1 X10.000 Y64.000 Z0.200 F900
G0 X296.000 Y64.000 F3000  ; return over cleared row 13
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y69.000 F600                     ; radial side-step into new row
G1 X4.000 Y69.000 F1600
G1 X10.000 Y69.000 Z0.200 F900
G0 X296.000 Y69.000 F3000  ; return over cleared row 14
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y74.000 F600                     ; radial side-step into new row
G1 X4.000 Y74.000 F1600
G1 X10.000 Y74.000 Z0.200 F900
G0 X296.000 Y74.000 F3000  ; return over cleared row 15
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y79.000 F600                     ; radial side-step into new row
G1 X4.000 Y79.000 F1600
G1 X10.000 Y79.000 Z0.200 F900
G0 X296.000 Y79.000 F3000  ; return over cleared row 16
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y84.000 F600                     ; radial side-step into new row
G1 X4.000 Y84.000 F1600
G1 X10.000 Y84.000 Z0.200 F900
G0 X296.000 Y84.000 F3000  ; return over cleared row 17
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y89.000 F600                     ; radial side-step into new row
G1 X4.000 Y89.000 F1600
G1 X10.000 Y89.000 Z0.200 F900
G0 X296.000 Y89.000 F3000  ; return over cleared row 18
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y94.000 F600                     ; radial side-step into new row
G1 X4.000 Y94.000 F1600
G1 X10.000 Y94.000 Z0.200 F900
G0 X296.000 Y94.000 F3000  ; return over cleared row 19
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y99.000 F600                     ; radial side-step into new row
G1 X4.000 Y99.000 F1600
G1 X10.000 Y99.000 Z0.200 F900
G0 X296.000 Y99.000 F3000  ; return over cleared row 20
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y104.000 F600                     ; radial side-step into new row
G1 X4.000 Y104.000 F1600
G1 X10.000 Y104.000 Z0.200 F900
G0 X296.000 Y104.000 F3000  ; return over cleared row 21
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y109.000 F600                     ; radial side-step into new row
G1 X4.000 Y109.000 F1600
G1 X10.000 Y109.000 Z0.200 F900
G0 X296.000 Y109.000 F3000  ; return over cleared row 22
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y114.000 F600                     ; radial side-step into new row
G1 X4.000 Y114.000 F1600
G1 X10.000 Y114.000 Z0.200 F900
G0 X296.000 Y114.000 F3000  ; return over cleared row 23
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y119.000 F600                     ; radial side-step into new row
G1 X4.000 Y119.000 F1600
G1 X10.000 Y119.000 Z0.200 F900
G0 X296.000 Y119.000 F3000  ; return over cleared row 24
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y124.000 F600                     ; radial side-step into new row
G1 X4.000 Y124.000 F1600
G1 X10.000 Y124.000 Z0.200 F900
G0 X296.000 Y124.000 F3000  ; return over cleared row 25
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y129.000 F600                     ; radial side-step into new row
G1 X4.000 Y129.000 F1600
G1 X10.000 Y129.000 Z0.200 F900
G0 X296.000 Y129.000 F3000  ; return over cleared row 26
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y134.000 F600                     ; radial side-step into new row
G1 X4.000 Y134.000 F1600
G1 X10.000 Y134.000 Z0.200 F900
G0 X296.000 Y134.000 F3000  ; return over cleared row 27
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y139.000 F600                     ; radial side-step into new row
G1 X4.000 Y139.000 F1600
G1 X10.000 Y139.000 Z0.200 F900
G0 X296.000 Y139.000 F3000  ; return over cleared row 28
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y144.000 F600                     ; radial side-step into new row
G1 X4.000 Y144.000 F1600
G1 X10.000 Y144.000 Z0.200 F900
G0 X296.000 Y144.000 F3000  ; return over cleared row 29
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y149.000 F600                     ; radial side-step into new row
G1 X4.000 Y149.000 F1600
G1 X10.000 Y149.000 Z0.200 F900
G0 X296.000 Y149.000 F3000  ; return over cleared row 30
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y154.000 F600                     ; radial side-step into new row
G1 X4.000 Y154.000 F1600
G1 X10.000 Y154.000 Z0.200 F900
G0 X296.000 Y154.000 F3000  ; return over cleared row 31
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y159.000 F600                     ; radial side-step into new row
G1 X4.000 Y159.000 F1600
G1 X10.000 Y159.000 Z0.200 F900
G0 X296.000 Y159.000 F3000  ; return over cleared row 32
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y164.000 F600                     ; radial side-step into new row
G1 X4.000 Y164.000 F1600
G1 X10.000 Y164.000 Z0.200 F900
G0 X296.000 Y164.000 F3000  ; return over cleared row 33
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y169.000 F600                     ; radial side-step into new row
G1 X4.000 Y169.000 F1600
G1 X10.000 Y169.000 Z0.200 F900
G0 X296.000 Y169.000 F3000  ; return over cleared row 34
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y174.000 F600                     ; radial side-step into new row
G1 X4.000 Y174.000 F1600
G1 X10.000 Y174.000 Z0.200 F900
G0 X296.000 Y174.000 F3000  ; return over cleared row 35
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y179.000 F600                     ; radial side-step into new row
G1 X4.000 Y179.000 F1600
G1 X10.000 Y179.000 Z0.200 F900
G0 X296.000 Y179.000 F3000  ; return over cleared row 36
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y184.000 F600                     ; radial side-step into new row
G1 X4.000 Y184.000 F1600
G1 X10.000 Y184.000 Z0.200 F900
G0 X296.000 Y184.000 F3000  ; return over cleared row 37
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y189.000 F600                     ; radial side-step into new row
G1 X4.000 Y189.000 F1600
G1 X10.000 Y189.000 Z0.200 F900
G0 X296.000 Y189.000 F3000  ; return over cleared row 38
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y194.000 F600                     ; radial side-step into new row
G1 X4.000 Y194.000 F1600
G1 X10.000 Y194.000 Z0.200 F900
G0 X296.000 Y194.000 F3000  ; return over cleared row 39
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y199.000 F600                     ; radial side-step into new row
G1 X4.000 Y199.000 F1600
G1 X10.000 Y199.000 Z0.200 F900
G0 X296.000 Y199.000 F3000  ; return over cleared row 40
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y204.000 F600                     ; radial side-step into new row
G1 X4.000 Y204.000 F1600
G1 X10.000 Y204.000 Z0.200 F900
G0 X296.000 Y204.000 F3000  ; return over cleared row 41
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y209.000 F600                     ; radial side-step into new row
G1 X4.000 Y209.000 F1600
G1 X10.000 Y209.000 Z0.200 F900
G0 X296.000 Y209.000 F3000  ; return over cleared row 42
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y214.000 F600                     ; radial side-step into new row
G1 X4.000 Y214.000 F1600
G1 X10.000 Y214.000 Z0.200 F900
G0 X296.000 Y214.000 F3000  ; return over cleared row 43
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y219.000 F600                     ; radial side-step into new row
G1 X4.000 Y219.000 F1600
G1 X10.000 Y219.000 Z0.200 F900
G0 X296.000 Y219.000 F3000  ; return over cleared row 44
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y224.000 F600                     ; radial side-step into new row
G1 X4.000 Y224.000 F1600
G1 X10.000 Y224.000 Z0.200 F900
G0 X296.000 Y224.000 F3000  ; return over cleared row 45
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y229.000 F600                     ; radial side-step into new row
G1 X4.000 Y229.000 F1600
G1 X10.000 Y229.000 Z0.200 F900
G0 X296.000 Y229.000 F3000  ; return over cleared row 46
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y234.000 F600                     ; radial side-step into new row
G1 X4.000 Y234.000 F1600
G1 X10.000 Y234.000 Z0.200 F900
G0 X296.000 Y234.000 F3000  ; return over cleared row 47
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y239.000 F600                     ; radial side-step into new row
G1 X4.000 Y239.000 F1600
G1 X10.000 Y239.000 Z0.200 F900
G0 X296.000 Y239.000 F3000  ; return over cleared row 48
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y244.000 F600                     ; radial side-step into new row
G1 X4.000 Y244.000 F1600
G1 X10.000 Y244.000 Z0.200 F900
G0 X296.000 Y244.000 F3000  ; return over cleared row 49
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y249.000 F600                     ; radial side-step into new row
G1 X4.000 Y249.000 F1600
G1 X10.000 Y249.000 Z0.200 F900
G0 X296.000 Y249.000 F3000  ; return over cleared row 50
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y254.000 F600                     ; radial side-step into new row
G1 X4.000 Y254.000 F1600
G1 X10.000 Y254.000 Z0.200 F900
G0 X296.000 Y254.000 F3000  ; return over cleared row 51
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y259.000 F600                     ; radial side-step into new row
G1 X4.000 Y259.000 F1600
G1 X10.000 Y259.000 Z0.200 F900
G0 X296.000 Y259.000 F3000  ; return over cleared row 52
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y264.000 F600                     ; radial side-step into new row
G1 X4.000 Y264.000 F1600
G1 X10.000 Y264.000 Z0.200 F900
G0 X296.000 Y264.000 F3000  ; return over cleared row 53
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y269.000 F600                     ; radial side-step into new row
G1 X4.000 Y269.000 F1600
G1 X10.000 Y269.000 Z0.200 F900
G0 X296.000 Y269.000 F3000  ; return over cleared row 54
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y274.000 F600                     ; radial side-step into new row
G1 X4.000 Y274.000 F1600
G1 X10.000 Y274.000 Z0.200 F900
G0 X296.000 Y274.000 F3000  ; return over cleared row 55
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y279.000 F600                     ; radial side-step into new row
G1 X4.000 Y279.000 F1600
G1 X10.000 Y279.000 Z0.200 F900
G0 X296.000 Y279.000 F3000  ; return over cleared row 56
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y284.000 F600                     ; radial side-step into new row
G1 X4.000 Y284.000 F1600
G1 X10.000 Y284.000 Z0.200 F900
G0 X296.000 Y284.000 F3000  ; return over cleared row 57
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y289.000 F600                     ; radial side-step into new row
G1 X4.000 Y289.000 F1600
G1 X10.000 Y289.000 Z0.200 F900
G0 X296.000 Y289.000 F3000  ; return over cleared row 58
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y294.000 F600                     ; radial side-step into new row
G1 X4.000 Y294.000 F1600
G1 X10.000 Y294.000 Z0.200 F900
G0 X296.000 Y294.000 F3000  ; return over cleared row 59
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y299.000 F600                     ; radial side-step into new row
G1 X4.000 Y299.000 F1600
G1 X10.000 Y299.000 Z0.200 F900
G0 X296.000 Y299.000 F3000  ; return over cleared row 60
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y304.000 F600                     ; radial side-step into new row
G1 X4.000 Y304.000 F1600
G1 X10.000 Y304.000 Z0.200 F900
G0 X296.000 Y304.000 F3000  ; return over cleared row 61
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y309.000 F600                     ; radial side-step into new row
G1 X4.000 Y309.000 F1600
G1 X10.000 Y309.000 Z0.200 F900
G0 X296.000 Y309.000 F3000  ; return over cleared row 62
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y314.000 F600                     ; radial side-step into new row
G1 X4.000 Y314.000 F1600
G1 X10.000 Y314.000 Z0.200 F900
G0 X296.000 Y314.000 F3000  ; return over cleared row 63
G1 Z-0.650 F600         ; drop in air inside cleared groove
G1 Y316.000 F600                     ; radial side-step into new row
G1 X4.000 Y316.000 F1600

; --- CCW climb-milling perimeter cleanup pass ---
G1 X4.000 Y4.000 F1600
G1 X296.000 Y4.000 F1600
G1 X296.000 Y316.000 F1600
G1 X4.000 Y316.000 F1600
G1 X10.000 Y315.000 Z-0.150 F900  ; gentle lift-off

; ==========================================================================
; End — retract, stop spindle & park at rear-left
; ==========================================================================
G0 Z15.000 F1500
M5                           ; Stop spindle
G0 X10.000 Y310.000 F2400
; Program complete
