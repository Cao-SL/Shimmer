//! shimmer-contract 的集成测试，对应计划 2.3 的 V1～V10。合成一个测试程序，减少链接次数。
//! 测试数据全部由程序生成或取自契约目录里的示例，不读任何照片。

mod common;

mod boundaries;
mod command_objects;
mod export_records;
mod registry_v1_1;
mod samples;
mod v10_dependencies;
mod v2_roundtrip;
mod v3_every_object;
mod v3_unknown;
mod v4_bad_input;
mod v5_upgrade;
mod v6_coalesce;
mod v6_interface;
mod v7_registry;
mod v8_new_operation;
mod v9_layer_rules;
