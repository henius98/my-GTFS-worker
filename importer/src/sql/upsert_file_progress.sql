INSERT INTO "0_import_progress" (FileName, CRC, LastProcessedLine, LastProcessedByte, Status, UpdatedAt)
VALUES (?1, ?2, ?3, ?4, ?5, CURRENT_TIMESTAMP)
ON CONFLICT(FileName) DO UPDATE SET
  CRC = excluded.CRC,
  LastProcessedLine = excluded.LastProcessedLine,
  LastProcessedByte = excluded.LastProcessedByte,
  Status = excluded.Status,
  UpdatedAt = CURRENT_TIMESTAMP
