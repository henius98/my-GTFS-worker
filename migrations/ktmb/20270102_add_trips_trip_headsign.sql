-- Migration: Add trip_headsign column to trips table for ktmb
ALTER TABLE trips ADD COLUMN trip_headsign TEXT;
