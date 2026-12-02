-- A video derivative can carry a poster frame captured from the encoded MP4.
-- Still-image compressions leave it NULL and use no poster.
ALTER TABLE media_compressions ADD COLUMN poster_hash TEXT;
