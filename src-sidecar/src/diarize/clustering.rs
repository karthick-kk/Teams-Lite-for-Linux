//! Agglomerative hierarchical clustering with cosine distance.
//!
//! Given a set of speaker embedding vectors, clusters them into an unknown
//! number of groups using agglomerative clustering with a cosine-distance
//! stopping threshold. No external crate needed — the algorithm is ~60 lines.
//!
//! Algorithm:
//! 1. Start with each embedding as its own cluster.
//! 2. Repeatedly merge the two closest clusters (by average-linkage cosine
//!    distance) until the closest pair exceeds the threshold.
//! 3. Return cluster labels (reindexed to 0-based contiguous).

/// Compute cosine similarity between two vectors.
fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    dot / (norm_a * norm_b)
}

/// Compute cosine distance = 1 - cosine_similarity.
fn cosine_distance(a: &[f32], b: &[f32]) -> f32 {
    1.0 - cosine_similarity(a, b)
}

/// Average-linkage distance between two clusters.
fn cluster_distance(embeddings: &[Vec<f32>], cluster_a: &[usize], cluster_b: &[usize]) -> f32 {
    let mut total = 0.0;
    let mut count = 0;
    for &i in cluster_a {
        for &j in cluster_b {
            total += cosine_distance(&embeddings[i], &embeddings[j]);
            count += 1;
        }
    }
    if count == 0 {
        return f32::MAX;
    }
    total / count as f32
}

/// Agglomerative clustering with cosine distance and threshold stopping.
///
/// Returns a vector of cluster labels (0-based, contiguous) with the same
/// length as `embeddings`.
pub fn agglomerative_cluster(embeddings: &[Vec<f32>], threshold: f64) -> Vec<usize> {
    let n = embeddings.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![0];
    }

    // Start with each embedding as its own cluster.
    let mut clusters: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();

    // Repeatedly merge closest clusters until threshold is exceeded.
    loop {
        if clusters.len() <= 1 {
            break;
        }

        // Find the two closest clusters.
        let mut min_dist = f32::MAX;
        let mut merge_i = 0;
        let mut merge_j = 1;

        for i in 0..clusters.len() {
            for j in (i + 1)..clusters.len() {
                let dist = cluster_distance(embeddings, &clusters[i], &clusters[j]);
                if dist < min_dist {
                    min_dist = dist;
                    merge_i = i;
                    merge_j = j;
                }
            }
        }

        // Stop if the closest pair exceeds the threshold.
        if min_dist > threshold as f32 {
            break;
        }

        // Merge cluster j into cluster i.
        let cluster_j = clusters.remove(merge_j);
        clusters[merge_i].extend(cluster_j);
    }

    // Assign labels: each embedding gets its cluster index.
    let mut labels = vec![0usize; n];
    for (cluster_idx, cluster) in clusters.iter().enumerate() {
        for &embedding_idx in cluster {
            labels[embedding_idx] = cluster_idx;
        }
    }

    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_embedding() {
        let embeddings = vec![vec![1.0, 0.0, 0.0]];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels, vec![0]);
    }

    #[test]
    fn test_two_identical_embeddings() {
        let embeddings = vec![vec![1.0, 0.0, 0.0], vec![1.0, 0.0, 0.0]];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels, vec![0, 0]);
    }

    #[test]
    fn test_two_distinct_embeddings() {
        // Cosine distance = 1.0 (orthogonal), threshold = 0.5 → no merge.
        let embeddings = vec![vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0]];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels, vec![0, 1]);
    }

    #[test]
    fn test_two_groups_of_similar() {
        // Group A: vectors near [1,0,0], Group B: vectors near [0,1,0]
        let embeddings = vec![
            vec![1.0, 0.01, 0.0],
            vec![0.99, 0.01, 0.0],
            vec![0.01, 1.0, 0.0],
            vec![0.01, 0.99, 0.0],
        ];
        let labels = agglomerative_cluster(&embeddings, 0.5);
        assert_eq!(labels[0], labels[1], "Group A should share a label");
        assert_eq!(labels[2], labels[3], "Group B should share a label");
        assert_ne!(labels[0], labels[2], "Groups A and B should differ");
    }

    #[test]
    fn test_empty_input() {
        let labels = agglomerative_cluster(&[], 0.5);
        assert!(labels.is_empty());
    }

    #[test]
    fn test_cosine_similarity_basic() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        assert!((cosine_similarity(&a, &b) - 1.0).abs() < 1e-5);

        let c = vec![0.0, 1.0, 0.0];
        assert!((cosine_similarity(&a, &c)).abs() < 1e-5);
    }
}
