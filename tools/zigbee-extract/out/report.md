# zigbee-herdsman-converters@26.141.0 (herdsman ^11.4.0), 4765 definitions, 6075 incl. white-labels

## Overall
| cat | defs | % | weighted % (1+whiteLabels) |
|---|---|---|---|
| a | 468 | 9.8 | 8.5 |
| b | 1613 | 33.9 | 29.8 |
| c | 305 | 6.4 | 6.5 |
| d1 | 1780 | 37.4 | 37.3 |
| d2 | 599 | 12.6 | 17.9 |
| a+b+c | 2386 | 50.1 | |

## Greedy: port named vendor blocks as Rust quirks (d1 -> portable)
| # blocks | last block added | d1 unlocked | total coverage % |
|---|---|---|---|
| 1 | philips.m.light | 586/1780 | 62.4 |
| 2 | ledvance.ledvanceLight | 689/1780 | 64.5 |
| 3 | tuya.modernExtend.tuyaOnOff | 787/1780 | 66.6 |
| 5 | tuya.modernExtend.tuyaLight | 889/1780 | 68.7 |
| 10 | tuya.valueConverter.tubularMotorDirection | 963/1780 | 70.3 |
| 15 | lumi.lumiModernExtend.lumiPreventReset | 1004/1780 | 71.1 |
| 20 | develco.develcoModernExtend.readGenBasicPrimaryVersions | 1032/1780 | 71.7 |
| 30 | lumi:toZigbee.lumi_switch_operation_mode_opple | 1100/1780 | 73.2 |
| 40 | legrand:tzLegrand.identify | 1156/1780 | 74.3 |
| 50 | local:heiman:heimanClusterSpecial:92d470 | 1192/1780 | 75.1 |
| 60 | local:nodon:options+onEvent+configure:49064a | 1229/1780 | 75.9 |

Top 30 blocks in greedy order: philips.m.light, ledvance.ledvanceLight, tuya.modernExtend.tuyaOnOff, ikea.ikeaLight, tuya.modernExtend.tuyaLight, lumi.lumiModernExtend.lumiZigbeeOTA, local:yale:fromZigbee+toZigbee+meta+exposes+configure:3721fc, tuya.valueConverter.coverPosition, lumi.lumiModernExtend.lumiLight, tuya.valueConverter.tubularMotorDirection, lumi:fromZigbee.lumi_specific, sunricher.extend.externalSwitchType, tuya:fz.on_off_action, sunricher.extend.minimumPWM, lumi.lumiModernExtend.lumiPreventReset, lumi:fromZigbee.lumi_action_multistate, lumi:fromZigbee.lumi_basic, lumi.lumiModernExtend.lumiOnOff, lumi.lumiModernExtend.lumiElectricityMeter, develco.develcoModernExtend.readGenBasicPrimaryVersions, local:orvibo:exposes+fromZigbee+toZigbee:df11bf, local:shinasystem:genOnOff:46c0af, local:slacky_diy:exposes+fromZigbee+configure:e55e68, lumi:fromZigbee.lumi_action, lumi:toZigbee.lumi_switch_power_outage_memory, adurosmart.extend.onOffReporting, philips.m.onOff, lumi:fromZigbee.lumi_power, tuya.valueConverter.coverPositionInverted, lumi:toZigbee.lumi_switch_operation_mode_opple
Distinct named vendor blocks needed by d1: 776

## d2 reasons (definitions may have several)
| reason | defs |
|---|---|
| inline converter | 249 |
| inline DP converter | 133 |
| fn-valued extend arg | 131 |
| function exposes | 84 |
| inline extend (one-off) | 71 |
| inline onEvent | 27 |
| complex configure | 23 |
fn-arg extends: m.poll 30, m.numeric 24, m.electricityMeter 20, tuya.modernExtend.tuyaOnOff 17, m.enumLookup 10, sonoff.withConditionalExpose 8, m.illuminance 4, tuya.modernExtend.combineActions 4, m.text 3, tuya.modernExtend.tuyaLightEffects 2

## Vendors
| vendor | defs | a | b | c | d1 | d2 | a+b+c % | +top20 blocks % | +all d1 % |
|---|---|---|---|---|---|---|---|---|---|
| IKEA | 101 | 0 | 16 | 0 | 84 | 1 | 15.8 | 81.2 | 99.0 |
| Philips/Signify | 613 | 0 | 2 | 0 | 610 | 1 | 0.3 | 95.9 | 99.8 |
| Aqara/Xiaomi | 195 | 0 | 6 | 0 | 181 | 8 | 3.1 | 26.7 | 95.9 |
| Tuya (vendor=Tuya) | 453 | 12 | 19 | 131 | 174 | 117 | 35.8 | 53.4 | 74.2 |
| Tuya platform (_TZ*/_TYZB* fp, any vendor) | 943 | 20 | 48 | 286 | 359 | 230 | 37.5 | 54.5 | 75.6 |
| Sonoff | 69 | 2 | 28 | 0 | 8 | 31 | 43.5 | 43.5 | 55.1 |
| Innr | 120 | 0 | 119 | 0 | 0 | 1 | 99.2 | 99.2 | 99.2 |
| Ledvance/Osram | 99 | 3 | 6 | 0 | 88 | 2 | 9.1 | 92.9 | 98.0 |
| Bosch | 19 | 1 | 1 | 0 | 14 | 3 | 10.5 | 10.5 | 84.2 |
| Danfoss | 3 | 0 | 0 | 0 | 0 | 3 | 0.0 | 0.0 | 0.0 |
| Schneider | 76 | 6 | 37 | 0 | 21 | 12 | 56.6 | 56.6 | 84.2 |
| Heiman | 84 | 36 | 13 | 1 | 28 | 6 | 59.5 | 59.5 | 92.9 |
| Moes | 51 | 0 | 4 | 10 | 25 | 12 | 27.5 | 47.1 | 76.5 |

## Vendor blocks needed per vendor group (d1 only)
| vendor | d1 defs | distinct blocks | top blocks (defs) |
|---|---|---|---|
| IKEA | 84 | 17 | ikea.ikeaLight (66), ikea.ikeaBattery (12), ikea.ikeaConfigureGenPollCtrl (4), ikea.ikeaConfigureRemote (4), ikea.ikeaArrowClick (2), ikea.ikeaBilresaDouble (2) |
| Philips/Signify | 610 | 15 | philips.m.light (588), philips.m.onOff (10), philips:fz.hue_wall_switch_device_mode (5), philips:tz.hue_wall_switch_device_mode (5), philips:fz.hue_motion_sensitivity (4), philips:fz.hue_motion_led_indication (4) |
| Aqara/Xiaomi | 181 | 140 | lumi.lumiModernExtend.lumiZigbeeOTA (131), lumi:fromZigbee.lumi_specific (71), lumi.lumiModernExtend.lumiPreventReset (60), lumi:fromZigbee.lumi_action_multistate (51), lumi:toZigbee.lumi_switch_power_outage_memory (39), lumi:fromZigbee.lumi_basic (37) |
| Tuya (vendor=Tuya) | 174 | 135 | tuya.modernExtend.tuyaOnOff (42), tuya.modernExtend.tuyaLight (21), tuya.valueConverter.coverPosition (14), tuya:fz.on_off_action (11), local:tuya:genOnOff:ec17ca (11), tuya:tz.power_on_behavior_1 (10) |
| Tuya platform (_TZ*/_TYZB* fp, any vendor) | 359 | 270 | tuya.modernExtend.tuyaOnOff (97), tuya.modernExtend.tuyaLight (34), tuya.valueConverter.coverPosition (28), tuya.valueConverter.tubularMotorDirection (21), legacy:tz.tuya_switch_state (17), tuya:fz.on_off_action (16) |
| Sonoff | 8 | 8 | local:sonoff:exposes+fromZigbee+toZigbee:90015b (4), local:sonoff:exposes+fromZigbee+toZigbee:132fda (3), local:sonoff:exposes+fromZigbee:884f0e (2), local:sonoff:exposes+fromZigbee+toZigbee:8c07b0 (2), local:sonoff:exposes+fromZigbee:42530f (2), ewelink.ewelinkModernExtend.ewelinkAction (1) |
| Innr | 0 | 0 |  |
| Ledvance/Osram | 88 | 4 | ledvance.ledvanceLight (85), local:ledvance:configure:22f63d (2), ledvance.ledvancePowerOnBehavior (2), ledvance:ledvanceFz.pbc_level_to_action (1) |
| Bosch | 14 | 35 | bosch.boschGeneralExtend.handleRenamedCustomCluster (7), bosch.boschGeneralExtend.handleZclVersionReadRequest (5), bosch.boschThermostatExtend.boostHeating (3), bosch.boschThermostatExtend.errorState (3), bosch.boschGeneralEnergyDeviceExtend.autoOff (3), bosch.boschDoorWindowContactExtend.reportButtonActions (3) |
| Danfoss | 0 | 0 |  |
| Schneider | 21 | 11 | local:schneider_electric:lightingBallastCfg:20ad41 (6), local:schneider_electric:dimmer_mode:e82ede (6), local:schneider_electric:wiserDeviceInfo:c1c9f4 (3), local:schneider_electric:seMetering:8043b7 (3), local:schneider_electric:lift_duration:77d726 (2), local:schneider_electric:fromZigbee:7417b4 (2) |
| Heiman | 28 | 16 | local:heiman:exposes+fromZigbee+toZigbee:6780c2 (15), local:heiman:heimanClusterSpecial:92d470 (14), local:heiman:exposes+fromZigbee+toZigbee:6fd2d6 (10), local:heiman:exposes+fromZigbee+toZigbee:5416b6 (10), local:heiman:exposes+fromZigbee+toZigbee:6abb17 (10), local:heiman:exposes+fromZigbee+toZigbee:54d746 (10) |
| Moes | 25 | 43 | tuya.modernExtend.tuyaOnOff (5), legacy:fz.tuya_switch (4), legacy:fz.moes_switch (4), legacy:tz.tuya_switch_state (4), legacy:tz.moes_switch (4), tuya.valueConverter.coverPosition (3) |

## Device types (by exposes)
| type | defs | a+b+c % | +top20 blocks % | +all d1 % |
|---|---|---|---|---|
| light | 1759 | 45.5 | 92.8 | 97.4 |
| switch/relay | 712 | 54.8 | 68.1 | 87.5 |
| remote/button | 421 | 45.1 | 49.4 | 81.5 |
| plug/switch w/ metering | 316 | 41.1 | 48.4 | 80.4 |
| temp/humidity/air | 293 | 77.5 | 77.8 | 87.7 |
| climate/TRV/thermostat | 255 | 28.2 | 28.2 | 58.0 |
| motion/presence | 229 | 69.4 | 70.3 | 83.4 |
| other | 177 | 59.9 | 60.5 | 76.8 |
| cover | 174 | 35.1 | 51.7 | 80.5 |
| contact | 124 | 68.5 | 72.6 | 92.7 |
| smoke/CO/gas | 94 | 61.7 | 61.7 | 85.1 |
| water leak | 69 | 78.3 | 82.6 | 91.3 |
| lock | 54 | 31.5 | 70.4 | 79.6 |
| energy meter | 53 | 30.2 | 32.1 | 54.7 |
| siren/alarm | 17 | 52.9 | 52.9 | 94.1 |
| vibration | 10 | 90.0 | 90.0 | 90.0 |
| fan | 8 | 37.5 | 37.5 | 62.5 |

## User devices
| model | vendor | def | cat | base blocks | vendor blocks | custom |
|---|---|---|---|---|---|---|
| SNZB-02P | SONOFF | sonoff#28 | b | m.deviceAddCustomCluster, m.battery, m.temperature, m.humidity, m.bindCluster, m.numeric |  |  |
| MCCGQ11LM | Aqara | lumi#68 | d1 | m.quirkCheckinInterval, m.forcePowerSource, m.identify | lumi:fromZigbee.lumi_basic, lumi:fromZigbee.lumi_contact |  |
| RTCGQ11LM | Aqara | lumi#60 | d1 | conv:occupancy_with_timeout, m.quirkCheckinInterval | lumi:fromZigbee.lumi_basic, lumi:fromZigbee.lumi_illuminance |  |
| 324131092621 | Philips | philips#379 | d1 | conv:ignore_command_on, conv:ignore_command_off_with_effect, conv:ignore_command_step, conv:ignore_command_stop, conv:battery, m.deviceAddCustomCluster, m.quirkCheckinInterval | philips:fz.hue_dimmer_switch |  |
| LED1545G12 | IKEA | ikea#0 | d1 | m.deviceAddCustomCluster, m.identify | ikea.ikeaLight |  |
| TS011F_plug_1 | Tuya | tuya#245 | d1 | m.identify | tuya.modernExtend.tuyaOnOff |  |

Distinct base modernExtend blocks used anywhere: 48; distinct generic legacy converters used: 182

## Base blocks used by a+b+c (definitions using each)
| block | portable defs | all defs |
|---|---|---|
| m.light | 778 | 864 |
| m.onOff | 354 | 522 |
| m.battery | 351 | 513 |
| conv:battery | 280 | 456 |
| m.deviceEndpoints | 244 | 423 |
| m.numeric | 208 | 404 |
| m.enumLookup | 184 | 382 |
| m.temperature | 175 | 239 |
| m.identify | 163 | 999 |
| m.binary | 152 | 281 |
| m.deviceAddCustomCluster | 144 | 838 |
| m.iasZoneAlarm | 130 | 180 |
| m.humidity | 116 | 157 |
| m.electricityMeter | 106 | 218 |
| conv:temperature | 101 | 150 |
| conv:on_off | 95 | 235 |
| conv:command_on | 90 | 130 |
| conv:command_off | 87 | 128 |
| m.commandsOnOff | 85 | 127 |
| m.illuminance | 79 | 119 |
| conv:command_stop | 71 | 104 |
| conv:command_move | 70 | 100 |
| conv:ias_contact_alarm_1 | 58 | 71 |
| m.commandsLevelCtrl | 57 | 86 |
| conv:ias_occupancy_alarm_1 | 50 | 58 |
| conv:metering | 50 | 85 |
| m.forcePowerSource | 47 | 102 |
| conv:humidity | 44 | 80 |
| conv:electrical_measurement | 39 | 78 |
| conv:command_recall | 37 | 48 |
| m.occupancy | 35 | 52 |
| m.windowCovering | 31 | 51 |
| conv:ias_water_leak_alarm_1 | 30 | 36 |
| m.co2 | 30 | 33 |
| conv:thermostat | 29 | 76 |
| conv:thermostat_local_temperature | 29 | 96 |
| conv:thermostat_occupied_heating_setpoint | 29 | 100 |
| conv:thermostat_system_mode | 29 | 90 |
| conv:command_step | 28 | 51 |
| m.pressure | 27 | 32 |
| conv:cover_position_tilt | 25 | 43 |
| conv:cover_state | 24 | 40 |
| conv:command_move_to_color_temp | 24 | 29 |
| m.commandsWindowCovering | 21 | 24 |
| m.commandsColorCtrl | 21 | 38 |
| m.thermostat | 20 | 42 |
| m.soilMoisture | 20 | 21 |
| conv:linkquality_from_basic | 17 | 19 |
| conv:identify | 17 | 52 |
| conv:thermostat_running_state | 17 | 58 |
| conv:command_move_to_color | 17 | 21 |
| m.commandsScenes | 15 | 34 |
| conv:thermostat_weekly_schedule | 15 | 32 |
| conv:thermostat_clear_weekly_schedule | 15 | 20 |
| conv:thermostat_control_sequence_of_operation | 14 | 29 |
| m.iasWarning | 13 | 19 |
| conv:ias_occupancy_alarm_1_with_timeout | 13 | 13 |
| m.bindCluster | 12 | 31 |
| conv:fan | 12 | 33 |
| conv:thermostat_occupied_cooling_setpoint | 12 | 21 |
| conv:fan_mode | 12 | 30 |
| conv:ias_smoke_alarm_1 | 12 | 15 |
| conv:lock | 12 | 20 |
| conv:command_arm | 11 | 12 |
| m.deviceTemperature | 11 | 18 |
| conv:ias_occupancy_alarm_2 | 11 | 11 |
| conv:thermostat_temperature_setpoint_hold | 11 | 12 |
| conv:lock_operation_event | 11 | 15 |
| conv:command_move_hue | 11 | 13 |
| conv:power_on_behavior | 11 | 34 |

## ZCL clusters touched by a+b+c (converter clusters, extend cluster args, configure ops)
genPowerCfg 348, genOnOff 252, ssIasZone 213, msTemperatureMeasurement 171, genLevelCtrl 113, msRelativeHumidity 87, genBasic 74, hvacThermostat 61, genTime 61, seMetering 54, haElectricalMeasurement 42, genScenes 40, genIdentify 35, hvacFanCtrl 34, msOccupancySensing 32, metering 31, lightingColorCtrl 31, closuresWindowCovering 29, msCO2 26, hvacUserInterfaceCfg 24, msIlluminanceMeasurement 20, ssIasAce 19, genAnalogInput 19, msPressureMeasurement 16, msSoilMoisture 13, closuresDoorLock 12, genMultistateInput 11, genBinaryInput 8, genAnalogOutput 8, genDeviceTempCfg 8, genAlarms 8, genGroups 8, manuSpecificSchneiderLightSwitchConfiguration 8, visaConfiguration 8, genPollCtrl 7, genMultistateOutput 7, lightingBallastCfg 6, pm25Measurement 6, genOnOffSwitchCfg 6, genBinaryOutput 5, manuSpecificYokisTemperatureMeasurement 5, electrical 4, genMultistateValue 4, msFormaldehyde 3, heimanClusterSpecial 3, msIlluminanceLevelSensing 2, gewissLed 2, haDiagnostic 2, manuSpecificIkeaSmartPlug 2, both 2, genOta 2, manuSpecificTuya 2, neoValve 2, genAnalogValue 2, shellyLightLevel 2, manuSpecificSinope 2, manuSpecificYandex 2, h2ActionEvent 1, ramsesTxCluster 1, msOzone 1, manuSpecificTuya2 1, ssIasWd 1, manuSpecificIkeaVocIndexMeasurement 1, manuSpecificLumi 1, genBinaryValue 1, repenicPrivateE00B 1, rtiTekFd22 1, manuSpecificSalus 1, manuSpecificSchneiderFanSwitchConfiguration 1, schneiderCycleTime 1, manuSpecificSengledMotionSensor 1, SlackyDiyCustomCluster 1, seMeterIdentification 1, customSonoffSnzb02d 1, customSonoffSnzb02ld 1, customSonoffSnzb02wd 1, customSonoffSnzb02p 1, msCarbonMonoxide 1, aircubeAirQuality 1, teelichtFlicker 1

## Tuya datapoints
named-basic 4382, basic 1046, inline 645, named 359, inline-trivial 198, none 62
basic factories: lookup 1011, divideBy 17, thresholdBlocks 8, scale 6, raw 2, divideByWithLimits 1, trueFalse 1
defs with DP tables: 546; of those cat c: 296

## Misc
ota: 846; configure fns: 1074 (data-only ops: 1051); dynamic exposes after prepare: 268; legacy fz/tz users: 1408; extend users: 4074
