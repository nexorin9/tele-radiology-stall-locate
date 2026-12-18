# 04 · HL7 v2 与 DICOM 元数据

> 与 `Hl7Adapter` / `DicomAdapter`、`field_specs()["hl7v2"]` / `["dicom"]` 对齐。

## HL7 v2（`ORM^O01` / `ORU^R01`）

| 段-字段 | 映射到 Event | 说明 |
|---------|--------------|------|
| `MSH-9` | 消息类型 | 只接受 `ORM^O01` 与 `ORU^R01` |
| `MSH-10` | `event_id` | **独立命名空间** `hl7:MSH-10`，不与平台事件号混用 |
| `OBR-3` | `request_no` | 申请单号（检查申请号） |
| `OBR-4` | `accession_no` | 检查号，参与三键互证 |
| `OBX-11` | `status_text` → `canonical_status` | 观察结果状态，经机构词表归一 |

段序错、缺 `OBX-11`、缺 MSH-10 一律拒收并落运行账，不猜状态。

## DICOM 元数据

| Tag | 映射到 Event | 说明 |
|-----|--------------|------|
| `0005,0008` | `org_code` | AE Title 对应机构码 |
| `0008,0081` | `accession_no` | Accession Number |
| `0020,000D` | 检查标识 | StudyInstanceUID，与申请单号互证 |

缺 tag 时该路取数失败并留痕；DICOM 只提供元数据，不读取影像像素、不参与诊断。
